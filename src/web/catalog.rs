//! A web instance exposes one startup database and a dedicated directory
//! of databases created by its administrators. Requests never supply paths.
use oxigindb::Database;
#[cfg(windows)]
#[path = "../move_windows.rs"]
mod move_windows;
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};

pub const PAGED_CACHE_MIB: usize = 16;
const MIB: usize = 1024 * 1024;

pub fn storage_label(db: &Database) -> String {
    if !db.is_paged() {
        return "Classic v1".into();
    }
    match db.cache_bytes() {
        Some(bytes) if bytes.is_multiple_of(MIB) => format!("Paged · {} MiB cache", bytes / MIB),
        Some(bytes) if bytes.is_multiple_of(1024) => format!("Paged · {} KiB cache", bytes / 1024),
        Some(bytes) => format!("Paged · {bytes} B cache"),
        None => "Paged".into(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    Open,
    CreateClassic,
    CreatePaged(usize),
}

// Long-running background work reserves only its case-folded name.
enum Handle {
    Open(Weak<Database>),
    Busy(Weak<()>),
}
impl Handle {
    fn live(&self) -> bool {
        match self {
            Self::Open(db) => db.strong_count() > 0,
            Self::Busy(lease) => lease.strong_count() > 0,
        }
    }
}

pub struct Catalog {
    pub primary: String,
    folder: PathBuf,
    active: Mutex<HashMap<String, Handle>>,
    // Opaque identities only. SQL text lives entirely in individual sessions.
    generations: Mutex<HashMap<String, Weak<FileIdentity>>>,
}

#[derive(PartialEq)]
struct FileIdentity {
    created: Option<std::time::SystemTime>,
    #[cfg(unix)]
    device_inode: (u64, u64),
}

pub struct Generation(Arc<FileIdentity>);
impl PartialEq for Generation {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

pub(super) fn validate(name: &str) -> Result<(), String> {
    let valid = !name.is_empty()
        && name.chars().count() <= 48
        && name.starts_with(|c: char| c.is_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-');
    if !valid {
        return Err("Use 1–48 letters, digits, underscores or hyphens. Start with a letter or digit and omit the file extension.".into());
    }
    let id = name.to_ascii_uppercase();
    let reserved = matches!(id.as_str(), "CON" | "PRN" | "NUL" | "AUX")
        || ["COM", "LPT"].iter().any(|prefix| {
            id.strip_prefix(prefix)
                .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
        });
    if reserved {
        return Err("This name is reserved. Choose another database name.".into());
    }
    Ok(())
}

#[cfg(windows)]
fn link(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes() & 0x400 != 0
}
#[cfg(not(windows))]
fn link(metadata: &fs::Metadata) -> bool {
    metadata.is_symlink()
}

pub(super) fn folder_exists(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(m) if !link(&m) && m.is_dir() => Ok(true),
        Ok(_) => Err("The database directory is not a regular folder.".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("Cannot access the database directory ({e}).")),
    }
}

// Count even broken links and non-database occupants as collisions. A name
// in the trash stays reserved until restoration, including on case-sensitive FS.
fn occupied(dir: &Path, key: &str) -> Result<bool, String> {
    if !folder_exists(dir)? {
        return Ok(false);
    }
    let target = format!("{key}.oxdb");
    for entry in fs::read_dir(dir).map_err(|e| format!("Cannot list databases ({e})."))? {
        let name = entry.map_err(|e| e.to_string())?.file_name();
        if name.to_str().is_some_and(|s| s.to_lowercase() == target) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn regular(path: &Path) -> Result<fs::Metadata, String> {
    let metadata =
        fs::symlink_metadata(path).map_err(|e| format!("Cannot inspect database ({e})."))?;
    if link(&metadata) || !metadata.is_file() {
        return Err("Only regular database files can be moved.".into());
    }
    Ok(metadata)
}

// Exact spelling is required, and an ambiguous case-folded name must never
// resolve to an active handle for a different file on case-sensitive systems.
fn require_name(names: &[String], name: &str, key: &str) -> Result<(), String> {
    if !names.iter().any(|n| n == name) {
        return Err("Database not found. Refresh the list and try again.".into());
    }
    if names.iter().filter(|n| n.to_lowercase() == key).count() != 1 {
        return Err("Multiple databases use this name. Resolve the name conflict first.".into());
    }
    Ok(())
}

fn check_file(path: &Path, opened: &fs::Metadata) -> Result<(), String> {
    let present = regular(path)?;
    #[cfg(unix)]
    let same = {
        use std::os::unix::fs::MetadataExt;
        opened.dev() == present.dev() && opened.ino() == present.ino()
    };
    #[cfg(not(unix))]
    let same = opened.created().ok() == present.created().ok()
        && opened.modified().ok() == present.modified().ok();
    if !same || opened.len() != present.len() {
        return Err("The database changed during this operation. Refresh and try again.".into());
    }
    Ok(())
}

impl Catalog {
    pub fn new(path: &Path) -> Self {
        let primary = path
            .file_stem()
            .and_then(|n| n.to_str())
            .unwrap_or("Main")
            .to_owned();
        let mut folder = path.as_os_str().to_os_string();
        folder.push(".databases");
        Self {
            primary,
            folder: PathBuf::from(folder),
            active: Mutex::new(HashMap::new()),
            generations: Mutex::new(HashMap::new()),
        }
    }

    // The caller holds a live managed database handle, excluding any move.
    // Retain identity across clean close/reopen without pinning a database.
    pub fn generation(&self, name: &str) -> Generation {
        let metadata = regular(&self.folder.join(format!("{name}.oxdb"))).ok();
        let stamp = FileIdentity {
            created: metadata.as_ref().and_then(|m| m.created().ok()),
            #[cfg(unix)]
            device_inode: {
                use std::os::unix::fs::MetadataExt;
                metadata.as_ref().map_or((0, 0), |m| (m.dev(), m.ino()))
            },
        };
        if metadata.is_none() || (!cfg!(unix) && stamp.created.is_none()) {
            return Generation(Arc::new(stamp));
        }
        let mut ids = self.generations.lock().unwrap_or_else(|e| e.into_inner());
        ids.retain(|_, id| id.strong_count() > 0);
        if let Some(id) = ids.get(name).and_then(Weak::upgrade)
            && *id == stamp
        {
            return Generation(id);
        }
        let id = Arc::new(stamp);
        ids.insert(name.to_owned(), Arc::downgrade(&id));
        Generation(id)
    }

    fn invalidate(&self, name: &str) {
        self.generations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
    }

    pub fn names(&self) -> Result<Vec<String>, String> {
        self.list(&self.folder)
    }

    pub fn trashed(&self) -> Result<Vec<String>, String> {
        if !folder_exists(&self.folder)? {
            return Ok(Vec::new());
        }
        self.list(&self.folder.join(".trash"))
    }

    fn list(&self, dir: &Path) -> Result<Vec<String>, String> {
        if !folder_exists(dir)? {
            return Ok(Vec::new());
        }
        let primary = self.primary.to_lowercase();
        let mut names = Vec::new();
        for entry in fs::read_dir(dir).map_err(|e| format!("Cannot list databases ({e})."))? {
            let path = entry.map_err(|e| e.to_string())?.path();
            let Some(name) = path.file_stem().and_then(|n| n.to_str()) else {
                continue;
            };
            if path.extension().is_some_and(|e| e == "oxdb")
                && validate(name).is_ok()
                && name.to_lowercase() != primary
                && fs::symlink_metadata(&path).is_ok_and(|m| !link(&m) && m.is_file())
            {
                names.push(name.to_owned());
            }
        }
        names.sort_by_key(|s| s.to_lowercase());
        Ok(names)
    }

    fn handles(&self) -> Result<std::sync::MutexGuard<'_, HashMap<String, Handle>>, String> {
        let mut handles = self
            .active
            .lock()
            .map_err(|_| "Database catalog unavailable.")?;
        handles.retain(|_, db| db.live());
        Ok(handles)
    }

    fn available(&self, key: &str, handles: &HashMap<String, Handle>) -> Result<(), String> {
        if key == self.primary.to_lowercase()
            || occupied(&self.folder, key)?
            || handles.contains_key(key)
        {
            return Err(
                "That database already exists. Switch to it or choose another name.".into(),
            );
        }
        if occupied(&self.folder.join(".trash"), key)? {
            return Err(
                "That name is reserved in Trash. Restore the database or choose another name."
                    .into(),
            );
        }
        Ok(())
    }

    fn ensure_folder(&self) -> Result<(), String> {
        if !folder_exists(&self.folder)? {
            fs::create_dir(&self.folder)
                .map_err(|e| format!("Cannot create the database directory ({e})."))?;
        }
        Ok(())
    }

    pub fn check_new(&self, name: &str) -> Result<(), String> {
        validate(name)?;
        let handles = self.handles()?;
        self.available(&name.to_lowercase(), &handles)
    }

    pub fn import<T>(
        &self,
        name: &str,
        copy: impl FnOnce(&Path) -> Result<T, String>,
    ) -> Result<T, String> {
        validate(name)?;
        let key = name.to_lowercase();
        let lease = Arc::new(());
        {
            let mut handles = self.handles()?;
            self.available(&key, &handles)?;
            self.ensure_folder()?;
            self.invalidate(name);
            handles.insert(key, Handle::Busy(Arc::downgrade(&lease)));
        }
        copy(&self.folder.join(format!("{name}.oxdb")))
    }

    pub fn select(&self, name: &str, selection: Selection) -> Result<Arc<Database>, String> {
        self.select_inner(name, selection, false)
    }

    pub fn for_backup(&self, name: &str) -> Result<Arc<Database>, String> {
        self.select_inner(name, Selection::Open, true)
    }

    fn select_inner(
        &self,
        name: &str,
        selection: Selection,
        background: bool,
    ) -> Result<Arc<Database>, String> {
        validate(name)?;
        let key = name.to_lowercase();
        let mut handles = self.handles()?;
        if selection != Selection::Open {
            self.available(&key, &handles)?;
            self.ensure_folder()?;
        } else {
            require_name(&self.names()?, name, &key)?;
            match handles.get(&key) {
                Some(Handle::Open(db)) => {
                    if let Some(db) = db.upgrade() {
                        return Ok(db);
                    }
                }
                Some(Handle::Busy(_)) => {
                    return Err(
                        "This database is being opened or imported. Try again shortly.".into(),
                    );
                }
                None => {}
            }
        }
        let path = self.folder.join(format!("{name}.oxdb"));
        if background {
            // Opening an inactive Classic database can replay a large log.
            // Keep unrelated sessions and migrations free to use the catalog.
            let lease = Arc::new(());
            handles.insert(key.clone(), Handle::Busy(Arc::downgrade(&lease)));
            drop(handles);
            let db = Arc::new(Database::open_existing(&path)?);
            self.handles()?
                .insert(key, Handle::Open(Arc::downgrade(&db)));
            return Ok(db);
        }
        let db = Arc::new(match selection {
            Selection::CreateClassic => Database::create(&path)?,
            Selection::CreatePaged(mib) => Database::create_paged(&path, mib * MIB)?,
            Selection::Open => Database::open_existing(&path)?,
        });
        if selection != Selection::Open {
            self.invalidate(name);
        }
        handles.insert(key, Handle::Open(Arc::downgrade(&db)));
        Ok(db)
    }

    /// Move a closed managed database between the catalog and its trash.
    /// Holding the catalog guard serializes moves with creation and selection.
    pub fn recycle(&self, name: &str, restore: bool) -> Result<(), String> {
        validate(name)?;
        let key = name.to_lowercase();
        if key == self.primary.to_lowercase() {
            return Err("The startup database cannot be moved.".into());
        }
        let handles = self.handles()?;
        if handles.contains_key(&key) {
            return Err("Database in use. Revoke its active API keys and switch all sessions to another database first.".into());
        }
        let names = if restore {
            self.trashed()?
        } else {
            self.names()?
        };
        require_name(&names, name, &key)?;
        let trash = self.folder.join(".trash");
        let (from, to) = if restore {
            (&trash, &self.folder)
        } else {
            (&self.folder, &trash)
        };
        let file_name = format!("{name}.oxdb");
        let source = from.join(&file_name);
        let destination = to.join(&file_name);
        if occupied(to, &key)? {
            return Err("The destination already contains this name.".into());
        }
        regular(&source)?;
        let mut options = fs::OpenOptions::new();
        options.read(true).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
        }
        let file = options
            .open(&source)
            .map_err(|e| format!("Cannot open the database ({e})."))?;
        file.try_lock().map_err(|e| {
            format!("Cannot lock the database for moving. Close other connections ({e}).")
        })?;
        let opened = file.metadata().map_err(|e| e.to_string())?;
        if link(&opened) || !opened.is_file() {
            return Err("Invalid database file.".into());
        }
        oxigindb::wal::validate_locked(&file)?;
        check_file(&source, &opened)?;
        if !restore && !folder_exists(&trash)? {
            fs::create_dir(&trash).map_err(|e| format!("Cannot create Trash ({e})."))?;
        }
        if !folder_exists(&self.folder)? || !folder_exists(&trash)? {
            return Err("Database directory changed during the move.".into());
        }
        check_file(&source, &opened)?;
        #[cfg(windows)]
        {
            move_windows::move_exclusive(&source, &destination, file)
                .map_err(|e| format!("Cannot move database ({e})."))?;
            self.invalidate(name);
            Ok(())
        }
        #[cfg(not(windows))]
        {
            // Unlike rename, hard_link never replaces the destination. On a
            // filesystem without hard links, failure leaves the source intact.
            fs::hard_link(&source, &destination).map_err(|e| {
                format!(
                    "Failed to create a hard link. The original database remains in place ({e})."
                )
            })?;
            check_file(&destination, &opened)?;
            check_file(&source, &opened)?;
            #[cfg(unix)]
            fs::File::open(to).and_then(|d| d.sync_all()).map_err(|e| {
                format!("Cannot synchronize destination. Both links retained ({e}).")
            })?;
            fs::remove_file(&source).map_err(|e| {
                format!("The destination was linked but the original name could not be removed. Both links retained ({e}).")
            })?;
            self.invalidate(name);
            #[cfg(unix)]
            fs::File::open(from)
                .and_then(|d| d.sync_all())
                .map_err(|e| format!("Database moved but directory sync failed ({e})."))?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Selection::{CreateClassic, CreatePaged, Open};

    #[test]
    fn migration_lease_excludes_case_aliases_and_releases_after_failure() {
        let dir = tempfile::tempdir().unwrap();
        let c = Catalog::new(&dir.path().join("Main.oxdb"));
        assert!(c.check_new("MAIN").is_err());
        assert!(c.check_new("../other").is_err());
        c.check_new("Shop").unwrap();
        assert!(!c.folder.exists());
        let result: Result<(), String> = c.import("Shop", |path| {
            assert!(!path.exists());
            assert!(c.select("shop", CreateClassic).is_err());
            assert!(c.check_new("SHOP").is_err());
            assert!(c.recycle("Shop", false).is_err());
            // Catalog access for another name remains possible during a copy.
            drop(c.select("Other", CreateClassic).unwrap());
            Err("copy failed".into())
        });
        assert!(result.is_err());
        c.check_new("Shop").unwrap();
        c.recycle("Other", false).unwrap();
        assert!(c.check_new("OTHER").is_err());
    }

    #[test]
    fn case_aliases_must_be_unambiguous() {
        let names = vec![String::from("Café"), String::from("CAFÉ")];
        assert!(require_name(&names, "Café", "café").is_err());
        assert!(require_name(&names[..1], "café", "café").is_err());
        assert!(require_name(&names[..1], "Café", "café").is_ok());
    }

    #[test]
    fn closed_database_roundtrips_with_its_name_reserved() {
        for storage in [CreateClassic, CreatePaged(PAGED_CACHE_MIB)] {
            roundtrip(storage);
        }
    }

    fn roundtrip(storage: Selection) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Main.oxdb");
        let catalog = Catalog::new(&path);
        assert!(catalog.trashed().unwrap().is_empty());
        for bad in ["main", "Main", "..", "../db", "CON", "not.oxdb"] {
            for restore in [true, false] {
                assert!(catalog.recycle(bad, restore).is_err());
            }
        }
        assert!(!catalog.folder.exists());
        let db = catalog.select("Café", storage).unwrap();
        assert_eq!(db.is_paged(), matches!(storage, CreatePaged(_)));
        db.execute("CREATE TABLE a(id INT PRIMARY KEY);INSERT INTO a VALUES (42)")
            .unwrap();
        let session = db.clone();
        drop(db);
        assert!(
            catalog
                .recycle("Café", false)
                .unwrap_err()
                .contains("API keys")
        );
        drop(session);
        let file = catalog.folder.join("Café.oxdb");
        let foreign = Database::open_existing(&file).unwrap();
        assert!(catalog.recycle("Café", false).is_err());
        drop(foreign);
        // Opening a Paged store can update its internal metadata. Compare
        // the closed file immediately before and after each move.
        let bytes = fs::read(&file).unwrap();
        catalog.recycle("Café", false).unwrap();
        assert!(catalog.names().unwrap().is_empty());
        assert!(!file.exists());
        let catalog = Catalog::new(&path);
        assert_eq!(catalog.trashed().unwrap(), ["Café"]);
        assert!(catalog.select("CAFÉ", CreateClassic).is_err());
        assert!(catalog.select("CAFÉ", CreatePaged(16)).is_err());
        assert!(catalog.select("Café", Open).is_err());
        let archived = catalog.folder.join(".trash/Café.oxdb");
        assert!(
            fs::read(&archived).unwrap() == bytes,
            "Trash changed the file"
        );
        let external = Database::open_existing(&archived).unwrap();
        assert!(catalog.recycle("Café", true).is_err());
        drop(external);
        let bytes = fs::read(&archived).unwrap();
        catalog.recycle("Café", true).unwrap();
        assert!(catalog.trashed().unwrap().is_empty());
        assert!(
            fs::read(&file).unwrap() == bytes,
            "Restore changed the file"
        );
        let restored = catalog.select("Café", Open).unwrap();
        assert_eq!(restored.is_paged(), matches!(storage, CreatePaged(_)));
        assert_eq!(restored.schema().unwrap().tables[0].rows, 1);
        assert_eq!(
            restored.execute("SELECT id FROM a").unwrap().rows,
            vec![vec![oxigindb::Value::Int(42)]]
        );
    }

    #[test]
    fn name_conflicts_and_incomplete_logs_are_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = Catalog::new(&dir.path().join("Main.oxdb"));
        drop(catalog.select("Orders", CreateClassic).unwrap());
        let source = catalog.folder.join("Orders.oxdb");
        let trash = catalog.folder.join(".trash");
        fs::create_dir(&trash).unwrap();
        let other = trash.join("orders.oxdb");
        fs::write(&other, b"keep").unwrap();
        let before = fs::read(&source).unwrap();
        assert!(catalog.recycle("Orders", false).is_err());
        assert_eq!(fs::read(&source).unwrap(), before);
        assert_eq!(fs::read(&other).unwrap(), b"keep");
        drop(catalog.select("Sales", CreateClassic).unwrap());
        catalog.recycle("Sales", false).unwrap();
        let blocker = catalog.folder.join("sALES.oxdb");
        fs::write(&blocker, b"keep existing").unwrap();
        assert!(catalog.recycle("Sales", true).is_err());
        assert_eq!(fs::read(blocker).unwrap(), b"keep existing");
        let partial = catalog.folder.join("Partial.oxdb");
        let mut torn = before;
        torn.extend_from_slice(b"TXN");
        fs::write(&partial, &torn).unwrap();
        assert!(catalog.recycle("Partial", false).is_err());
        assert_eq!(fs::read(partial).unwrap(), torn);
        assert!(!trash.join("Partial.oxdb").exists());
    }

    #[test]
    fn malformed_trash_directory_blocks_moves_and_reuse() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = Catalog::new(&dir.path().join("Main.oxdb"));
        drop(catalog.select("Orders", CreateClassic).unwrap());
        fs::write(catalog.folder.join(".trash"), b"occupied").unwrap();
        assert!(catalog.trashed().is_err());
        assert!(catalog.recycle("Orders", false).is_err());
        assert!(catalog.select("New", CreateClassic).is_err());
        assert_eq!(catalog.names().unwrap(), ["Orders"]);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_excluded_from_managed_moves() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let catalog = Catalog::new(&dir.path().join("Main.oxdb"));
        drop(catalog.select("Orders", CreateClassic).unwrap());
        symlink(
            catalog.folder.join("Orders.oxdb"),
            catalog.folder.join("Alias.oxdb"),
        )
        .unwrap();
        assert!(catalog.recycle("Alias", false).is_err());
        symlink(dir.path(), catalog.folder.join(".trash")).unwrap();
        assert!(catalog.recycle("Orders", false).is_err());
        assert!(catalog.trashed().is_err());
        assert!(!dir.path().join("Orders.oxdb").exists());
    }
    #[test]
    fn only_managed_names_and_never_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = Catalog::new(&dir.path().join("Main.oxdb"));
        for bad in [
            "",
            "..",
            "a.oxdb",
            "C:\\test",
            "/test",
            "..\\main",
            "folder/test",
            "CON",
            "LpT4",
            "cOm²",
            "name:stream",
            "-a",
            "MAIN",
            "a ",
        ] {
            assert!(catalog.select(bad, CreateClassic).is_err(), "{bad}");
        }
        assert!(!catalog.folder.exists());
        let db = catalog.select("Büro_12", CreateClassic).unwrap();
        assert!(db.schema().unwrap().tables.is_empty());
        db.execute("CREATE TABLE a (id INT);INSERT INTO a VALUES (1)")
            .unwrap();
        assert!(catalog.select("büro_12", CreateClassic).is_err());
        assert!(Arc::ptr_eq(&db, &catalog.select("Büro_12", Open).unwrap()));
        drop(db);
        let restarted = Catalog::new(&dir.path().join("Main.oxdb"));
        assert_eq!(restarted.names().unwrap(), vec!["Büro_12"]);
        assert_eq!(
            restarted
                .select("Büro_12", Open)
                .unwrap()
                .schema()
                .unwrap()
                .tables[0]
                .rows,
            1
        );
        assert!(restarted.select("missing", Open).is_err());
    }
}
