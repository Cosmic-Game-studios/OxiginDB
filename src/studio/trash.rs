//! Reversible local moves. Only a locked, complete database may be moved.
use super::*;
use std::fs::{self, File};

const TRASH: &str = "OxiginDB Trash";

fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn io_error(e: std::io::Error) -> String {
    e.to_string()
}

fn check_path(path: &Path, restoring: bool, lang: Lang) -> Result<(), String> {
    let invalid = lang.text(
        "Choose a regular .oxdb file outside managed folders and links.",
        "Wähle eine normale .oxdb-Datei außerhalb verwalteter Ordner und Verknüpfungen.",
    );
    if !path.is_absolute()
        || !path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("oxdb"))
        || path
            .file_name()
            .is_none_or(|s| s.to_string_lossy().contains(':'))
    {
        return Err(invalid.into());
    }
    for (i, p) in path.ancestors().enumerate() {
        let meta = fs::symlink_metadata(p).map_err(io_error)?;
        if linked(&meta) || (i == 0 && !meta.is_file()) {
            return Err(invalid.into());
        }
        if let Some(name) = p.file_name() {
            let name = name.to_string_lossy();
            if name.to_ascii_lowercase().ends_with(".databases")
                || (!restoring && name.eq_ignore_ascii_case(TRASH))
            {
                return Err(invalid.into());
            }
        }
    }
    let mut sibling = path.as_os_str().to_os_string();
    sibling.push(".databases");
    match fs::symlink_metadata(sibling) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(lang
            .text(
                "This database has a managed database folder.",
                "Diese Datenbank besitzt einen verwalteten Datenbankordner.",
            )
            .into()),
    }
}

fn validate(
    path: &Path,
    current: Option<&Path>,
    restoring: bool,
    lang: Lang,
) -> Result<File, String> {
    check_path(path, restoring, lang)?;
    let busy = lang.text(
        "Close this database in Studio and other applications first.",
        "Schließe diese Datenbank zuerst in Studio und anderen Anwendungen.",
    );
    if let Some(current) = current
        && current.canonicalize().map_err(io_error)? == path.canonicalize().map_err(io_error)?
    {
        return Err(busy.into());
    }
    let file = File::open(path).map_err(io_error)?;
    file.try_lock().map_err(|_| busy.to_owned())?;
    oxigindb::wal::validate_locked(&file).map_err(|e| {
        format!(
            "{}\n{e}",
            lang.text(
                "Database validation failed. No file was moved.",
                "Prüfung fehlgeschlagen. Keine Datei wurde verschoben.",
            )
        )
    })?;
    Ok(file)
}

// Never overwrite a file created while the restore prompt was on screen.
#[cfg(windows)]
#[path = "../move_windows.rs"]
mod move_windows;
#[cfg(windows)]
use move_windows::move_exclusive;

#[cfg(not(windows))]
fn move_exclusive(from: &Path, to: &Path, _guard: File) -> Result<(), String> {
    fs::hard_link(from, to).map_err(io_error)?;
    fs::remove_file(from).map_err(io_error)
}

fn move_to_trash(path: &Path, guard: File, lang: Lang) -> Result<PathBuf, String> {
    check_path(path, false, lang)?;
    // The confirmation may have been open for a while. A replaced file
    // would no longer be covered by the original lock.
    let selected = guard.metadata().map_err(io_error)?;
    let candidate = File::open(path).map_err(io_error)?;
    let now = candidate.metadata().map_err(io_error)?;
    #[cfg(unix)]
    let changed = {
        use std::os::unix::fs::MetadataExt;
        (selected.dev(), selected.ino()) != (now.dev(), now.ino())
    };
    #[cfg(not(unix))]
    let changed = selected.len() != now.len()
        || selected.created().ok() != now.created().ok()
        || selected.modified().ok() != now.modified().ok()
        || !matches!(candidate.try_lock(), Err(std::fs::TryLockError::WouldBlock));
    if changed {
        return Err(lang
            .text(
                "The selected file changed. Select it again.",
                "Die gewählte Datei hat sich geändert. Bitte erneut auswählen.",
            )
            .into());
    }
    let trash = path.parent().unwrap().join(TRASH);
    match fs::create_dir(&trash) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.to_string()),
    }
    let meta = fs::symlink_metadata(&trash).map_err(io_error)?;
    if !meta.is_dir() || linked(&meta) {
        return Err(lang
            .text("Invalid trash folder.", "Ungültiger Papierkorb.")
            .into());
    }
    // Disarm automatic cleanup before placing a database in the directory.
    let dir = tempfile::Builder::new()
        .prefix("db-")
        .tempdir_in(&trash)
        .map_err(io_error)?
        .keep();
    let target = dir.join(path.file_name().unwrap());
    move_exclusive(path, &target, guard)?;
    Ok(target)
}

impl Studio {
    pub(super) fn trash_dialog(&self) {
        let lang = self.lang;
        let Some(path) = FileDialog::new()
            .set_title(lang.text("Delete a closed database", "Geschlossene Datenbank löschen"))
            .add_filter("OxiginDB", &["oxdb"])
            .pick_file()
        else {
            return;
        };
        let result = (|| -> Result<(), String> {
            let guard = validate(&path, self.path.as_deref(), false, lang)?;
            let body = format!("{}\n\n{}",path.display(),lang.text(
                "The database will move to OxiginDB Trash beside the original file. You can move it back later.",
                "Die Datei wird in den benachbarten Ordner „OxiginDB Trash“ verschoben. Du kannst sie später zurückverschieben.",
            ));
            if !confirm(
                lang.text(
                    "Move this database to trash?",
                    "Diese Datenbank in den Papierkorb verschieben?",
                ),
                &body,
            ) {
                return Ok(());
            }
            let target = move_to_trash(&path, guard, lang)?;
            let undo = MessageDialog::new()
                .set_title(lang.text(
                    "Database moved to trash",
                    "Datenbank in den Papierkorb verschoben",
                ))
                .set_description(format!(
                    "{}\n\n{}",
                    target.display(),
                    lang.text(
                        "Restore the database to its original location now?",
                        "Die Datenbank jetzt am ursprünglichen Speicherort wiederherstellen?",
                    )
                ))
                .set_buttons(MessageButtons::YesNo)
                .show();
            if undo == MessageDialogResult::Yes {
                let guard = validate(&target, self.path.as_deref(), true, lang)?;
                move_exclusive(&target, &path, guard)
                    .map_err(|e| format!("{e}\n\n{}", target.display()))?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            show_err(&error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn move_restore_and_collision_are_lossless() {
        for storage in [Storage::Classic, Storage::Paged] {
            check_move_restore(storage);
        }
    }

    fn check_move_restore(storage: Storage) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("test.oxdb");
        let db = storage.create(&p).unwrap();
        db.execute("CREATE TABLE a (i INTEGER); INSERT INTO a VALUES (3)")
            .unwrap();
        assert!(validate(&p, None, false, Lang::En).is_err());
        drop(db);
        assert!(validate(&p, Some(&p), false, Lang::En).is_err());
        let bytes = fs::read(&p).unwrap();
        let guard = validate(&p, None, false, Lang::De).unwrap();
        let target = move_to_trash(&p, guard, Lang::De).unwrap();
        assert!(!p.exists());
        assert_eq!(fs::read(&target).unwrap(), bytes);
        assert!(validate(&target, None, false, Lang::En).is_err());
        let collision = d.path().join("other.oxdb");
        fs::write(&collision, b"keep").unwrap();
        let guard = validate(&target, None, true, Lang::De).unwrap();
        assert!(move_exclusive(&target, &collision, guard).is_err());
        assert_eq!(fs::read(collision).unwrap(), b"keep");
        let guard = validate(&target, None, true, Lang::De).unwrap();
        move_exclusive(&target, &p, guard).unwrap();
        assert_eq!(fs::read(&p).unwrap(), bytes);
        assert!(!target.exists());
    }

    #[test]
    fn replaced_file_is_not_moved_after_confirmation() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("first.oxdb");
        drop(Database::create(&p).unwrap());
        let guard = validate(&p, None, false, Lang::En).unwrap();
        fs::rename(&p, d.path().join("renamed.oxdb")).unwrap();
        fs::write(&p, b"replacement").unwrap();
        assert!(move_to_trash(&p, guard, Lang::En).is_err());
        assert_eq!(fs::read(&p).unwrap(), b"replacement");
    }

    #[test]
    fn invalid_and_managed_files_are_left_intact() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("invalid.oxdb");
        fs::write(&p, b"test").unwrap();
        assert!(validate(&p, None, false, Lang::De).is_err());
        assert_eq!(fs::read(p).unwrap(), b"test");
        let p = d.path().join("valid.oxdb");
        drop(Database::create(&p).unwrap());
        let dir = d.path().join("valid.oxdb.databases");
        fs::create_dir(&dir).unwrap();
        let child = dir.join("child.oxdb");
        drop(Database::create(&child).unwrap());
        for path in [p, child] {
            assert!(validate(&path, None, false, Lang::En).is_err());
            assert!(path.exists());
        }
    }
}
