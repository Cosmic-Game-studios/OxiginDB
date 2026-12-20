//! A web instance exposes one startup database and a dedicated directory
//! of databases created by its administrators. Requests never supply paths.
use oxigindb::Database;
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};

pub struct Catalog {
    pub primary: String,
    folder: PathBuf,
    active: Mutex<HashMap<String, Weak<Database>>>,
}

fn validate(name: &str) -> Result<(), String> {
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
        }
    }

    fn folder_exists(&self) -> Result<bool, String> {
        match fs::symlink_metadata(&self.folder) {
            Ok(m) if !link(&m) && m.is_dir() => Ok(true),
            Ok(_) => Err("The database directory is not a regular folder.".into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(format!("Cannot access the database directory ({e}).")),
        }
    }

    pub fn names(&self) -> Result<Vec<String>, String> {
        if !self.folder_exists()? {
            return Ok(Vec::new());
        }
        let mut names = Vec::new();
        for entry in
            fs::read_dir(&self.folder).map_err(|e| format!("Cannot list databases ({e})."))?
        {
            let path = entry.map_err(|e| e.to_string())?.path();
            let Some(name) = path.file_stem().and_then(|n| n.to_str()) else {
                continue;
            };
            if path.extension().is_some_and(|e| e == "oxdb")
                && validate(name).is_ok()
                && fs::symlink_metadata(&path).is_ok_and(|m| !link(&m) && m.is_file())
            {
                names.push(name.to_owned());
            }
        }
        names.sort_by_key(|s| s.to_lowercase());
        Ok(names)
    }

    pub fn select(&self, name: &str, create: bool) -> Result<Arc<Database>, String> {
        validate(name)?;
        let key = name.to_lowercase();
        let mut handles = self
            .active
            .lock()
            .map_err(|_| "Database catalog unavailable.")?;
        handles.retain(|_, db| db.strong_count() > 0);
        let names = self.names()?;
        if create {
            if key == self.primary.to_lowercase()
                || names.iter().any(|n| n.to_lowercase() == key)
                || handles.contains_key(&key)
            {
                return Err(
                    "That database already exists. Switch to it or choose another name.".into(),
                );
            }
            if !self.folder_exists()? {
                fs::create_dir(&self.folder)
                    .map_err(|e| format!("Cannot create the database directory ({e})."))?;
            }
        } else {
            if !names.iter().any(|n| n == name) {
                return Err("Database not found. Refresh the list and try again.".into());
            }
            if let Some(db) = handles.get(&key).and_then(Weak::upgrade) {
                return Ok(db);
            }
        }
        let path = self.folder.join(format!("{name}.oxdb"));
        let db = Arc::new(if create {
            Database::create(&path)?
        } else {
            Database::open_existing(&path)?
        });
        handles.insert(key, Arc::downgrade(&db));
        Ok(db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
            assert!(catalog.select(bad, true).is_err(), "{bad}");
        }
        assert!(!catalog.folder.exists());
        let db = catalog.select("Büro_12", true).unwrap();
        assert!(db.schema().unwrap().tables.is_empty());
        db.execute("CREATE TABLE a (id INT);INSERT INTO a VALUES (1)")
            .unwrap();
        assert!(catalog.select("büro_12", true).is_err());
        assert!(Arc::ptr_eq(&db, &catalog.select("Büro_12", false).unwrap()));
        drop(db);
        let restarted = Catalog::new(&dir.path().join("Main.oxdb"));
        assert_eq!(restarted.names().unwrap(), vec!["Büro_12"]);
        assert_eq!(
            restarted
                .select("Büro_12", false)
                .unwrap()
                .schema()
                .unwrap()
                .tables[0]
                .rows,
            1
        );
        assert!(restarted.select("missing", false).is_err());
    }
}
