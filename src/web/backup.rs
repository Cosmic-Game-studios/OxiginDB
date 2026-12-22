//! Opt-in backup of the startup database and explicitly named managed files.
//! Only the process environment configures this worker. The browser receives
//! a status summary, never a path, passphrase or vault error.
use crate::{App, Server, catalog, secret};
use oxigindb::vault;
use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

const MAX_MANAGED: usize = 7;

#[derive(Default)]
pub struct Status(Mutex<Option<Progress>>);

struct Progress {
    minutes: u64,
    databases: String,
    phase: String,
    last_good: Option<Instant>,
}

impl Status {
    pub fn describe(&self) -> String {
        let Ok(status) = self.0.lock() else {
            return "Status unavailable.".into();
        };
        let Some(p) = status.as_ref() else {
            return "Off. Set OXIGIN_BACKUP_DIR and OXIGIN_BACKUP_PASSPHRASE before launch to enable backups.".into();
        };
        let age = p
            .last_good
            .map(|at| format!("Last complete run {} min ago.", at.elapsed().as_secs() / 60))
            .unwrap_or_else(|| "No complete run yet.".into());
        format!(
            "Every {} min · {}. {} {age}",
            p.minutes, p.databases, p.phase
        )
    }
}

pub struct Schedule {
    folder: PathBuf,
    passphrase: Zeroizing<String>,
    minutes: u64,
    cap: usize,
    managed: Vec<String>,
}

impl Schedule {
    pub fn from_env() -> Result<Option<Self>, String> {
        let Some(path) = env::var_os("OXIGIN_BACKUP_DIR") else {
            return Ok(None);
        };
        let read = |key| {
            env::var_os(key)
                .map(|s| s.into_string().map_err(|_| format!("Invalid {key}.")))
                .transpose()
        };
        let pass = read("OXIGIN_BACKUP_PASSPHRASE")?
            .ok_or("Set OXIGIN_BACKUP_PASSPHRASE before enabling backups.")?;
        Self::new(
            path.into(),
            Zeroizing::new(pass),
            read("OXIGIN_BACKUP_MINUTES")?.as_deref().unwrap_or("1440"),
            read("OXIGIN_BACKUP_MAX_FILES")?.as_deref().unwrap_or("64"),
            read("OXIGIN_BACKUP_DATABASES")?.as_deref().unwrap_or(""),
        )
        .map(Some)
    }

    fn new(
        folder: PathBuf,
        passphrase: Zeroizing<String>,
        interval: &str,
        limit: &str,
        names: &str,
    ) -> Result<Self, String> {
        vault::check_passphrase(passphrase.as_bytes())?;
        if !folder.is_absolute() || !catalog::folder_exists(&folder)? {
            return Err(
                "OXIGIN_BACKUP_DIR must name an existing private directory using an absolute path."
                    .into(),
            );
        }
        let minutes = interval
            .parse::<u64>()
            .ok()
            .filter(|n| (5..=10080).contains(n))
            .ok_or("OXIGIN_BACKUP_MINUTES must be 5 to 10080.")?;
        let cap = limit
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=512).contains(n))
            .ok_or("OXIGIN_BACKUP_MAX_FILES must be 1 to 512.")?;
        let mut managed = vec![];
        let mut unique = HashSet::new();
        if !names.is_empty() {
            for name in names.split(',').map(str::trim) {
                catalog::validate(name)?;
                if managed.len() == MAX_MANAGED || !unique.insert(name.to_lowercase()) {
                    return Err(
                        "Specify up to seven distinct managed names in OXIGIN_BACKUP_DATABASES."
                            .into(),
                    );
                }
                managed.push(name.to_owned());
            }
        }
        if cap <= managed.len() {
            return Err("OXIGIN_BACKUP_MAX_FILES must allow at least one full backup run.".into());
        }
        Ok(Self {
            folder,
            passphrase,
            minutes,
            cap,
            managed,
        })
    }

    pub fn start(self, app: &App) {
        let mut databases = format!("startup database {}", app.catalog.primary);
        if !self.managed.is_empty() {
            databases.push_str(" and managed databases ");
            databases.push_str(&self.managed.join(", "));
        }
        *app.backups.0.lock().unwrap() = Some(Progress {
            minutes: self.minutes,
            databases,
            phase: "Starting.".into(),
            last_good: None,
        });
        let interval = Duration::from_secs(self.minutes * 60);
        let schedule = Arc::new(self);
        let weak = Arc::downgrade(app);
        // Wait for this run to finish, then wait a full interval. Neither slow
        // disks nor a sleeping laptop can accumulate overlapping jobs.
        tokio::spawn(async move {
            while let Some(app) = weak.upgrade() {
                let task = schedule.clone();
                let worker = app.clone();
                if let Ok(mut status) = app.backups.0.lock()
                    && let Some(p) = status.as_mut()
                {
                    p.phase = "Running.".into();
                }
                let result = tokio::task::spawn_blocking(move || task.run(&worker))
                    .await
                    .unwrap_or(Err(
                        "Backup worker interrupted. Check the destination.".into()
                    ));
                if let Ok(mut status) = app.backups.0.lock()
                    && let Some(p) = status.as_mut()
                {
                    p.phase = match result {
                        Ok(()) => {
                            p.last_good = Some(Instant::now());
                            "Saved.".into()
                        }
                        Err(message) => {
                            eprintln!("OxiginWeb: {message}");
                            message
                        }
                    };
                }
                drop(app);
                tokio::time::sleep(interval).await;
            }
        });
    }

    fn check_space(&self) -> Result<(), String> {
        // Never rotate or delete existing files. Count all .oxbak names,
        // including foreign or linked entries. Bound directory traversal too.
        const ACCESS: &str = "Check access to the private backup directory.";
        if !catalog::folder_exists(&self.folder).unwrap_or(false) {
            return Err(ACCESS.into());
        }
        let mut count = 0;
        for (i, item) in fs::read_dir(&self.folder).map_err(|_| ACCESS)?.enumerate() {
            if i >= 4096 {
                return Err(
                    "Choose a dedicated backup folder with fewer than 4096 entries.".into(),
                );
            }
            if item
                .map_err(|_| ACCESS)?
                .path()
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("oxbak"))
            {
                count += 1;
            }
        }
        if count + 1 + self.managed.len() > self.cap {
            return Err(
                "Backup folder full. Archive older .oxbak files to make room for a complete run."
                    .into(),
            );
        }
        Ok(())
    }

    fn run(&self, app: &Server) -> Result<(), String> {
        self.check_space()?;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "Check the system clock.")?
            .as_millis();
        let id = secret().map_err(|_| "Cannot create backup name.")?;
        let prefix = format!("web-{stamp}-{}", &id[..16]);
        let mut failures = vec![];
        for name in std::iter::once(None).chain(self.managed.iter().map(Some)) {
            let (label, db) = match name {
                Some(name) => (format!("managed-{name}"), app.catalog.for_backup(name)),
                None => ("startup".to_owned(), Ok(app.db.clone())),
            };
            let dest = self.folder.join(format!("{prefix}-{label}.oxbak"));
            // Exactly one handle at a time, no catalog, session or status
            // mutex while performing the snapshot and encryption.
            if db
                .and_then(|db| vault::backup(&db, dest, self.passphrase.as_bytes()))
                .is_err()
            {
                failures.push(label);
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "Backup failed for {}. Check database access, free space and folder permissions.",
                failures.join(", ")
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Database, security::Tokens};
    const PASS: &str = "local synthetic test passphrase";

    #[test]
    fn backup_limits_require_an_explicit_safe_destination() {
        let folder = tempfile::tempdir().unwrap();
        let config = |interval: &str, cap: &str, names: &str| {
            Schedule::new(
                folder.path().into(),
                Zeroizing::new(PASS.into()),
                interval,
                cap,
                names,
            )
        };
        for (interval, cap, names) in [
            ("0", "2", ""),
            ("4", "2", ""),
            ("10081", "2", ""),
            ("5", "0", ""),
            ("5", "513", ""),
            ("5", "1", "Shop"),
            ("5", "8", "Shop,shop"),
            ("5", "8", "../other"),
            ("5", "9", "a,b,c,d,e,f,g,h"),
        ] {
            assert!(config(interval, cap, names).is_err());
        }
        assert!(
            Schedule::new("relative".into(), Zeroizing::new(PASS.into()), "5", "1", "").is_err()
        );
        assert!(
            Schedule::new(
                folder.path().into(),
                Zeroizing::new("short".into()),
                "5",
                "1",
                ""
            )
            .is_err()
        );
        let target = folder.path().join("unrelated.OXBAK");
        fs::write(&target, b"keep").unwrap();
        let schedule = config("5", "1", "").unwrap();
        assert!(schedule.check_space().is_err());
        assert_eq!(fs::read(target).unwrap(), b"keep");
        assert!(config("5", "2", "").unwrap().check_space().is_ok());
    }

    #[tokio::test]
    async fn worker_backs_up_selected_databases_then_pauses_at_capacity() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("Main.oxdb");
        let primary = Database::create(&main).unwrap();
        primary
            .execute("CREATE TABLE a(id INT); INSERT INTO a VALUES (1)")
            .unwrap();
        let app =
            Server::new(primary, &main, 7433, None, Tokens::new(None, None).unwrap()).unwrap();
        let shop = app
            .catalog
            .select("Shop", catalog::Selection::CreatePaged(4))
            .unwrap();
        shop.execute("CREATE TABLE b(id INT); INSERT INTO b VALUES (2)")
            .unwrap();
        drop(shop);
        drop(
            app.catalog
                .select("Other", catalog::Selection::CreateClassic)
                .unwrap(),
        );
        let configure = || {
            Schedule::new(
                dir.path().into(),
                Zeroizing::new(PASS.into()),
                "5",
                "2",
                "Shop",
            )
            .unwrap()
        };
        configure().start(&app);
        tokio::time::timeout(Duration::from_secs(180), async {
            loop {
                let status = app.backups.describe();
                assert!(!status.contains(PASS) && !status.contains(dir.path().to_str().unwrap()));
                assert!(!status.contains("failed"), "{status}");
                if status.contains("Saved.") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
        assert!(configure().run(&app).unwrap_err().contains("full"));
        let archives = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|s| s == "oxbak"))
            .collect::<Vec<_>>();
        assert_eq!(archives.len(), 2);
        assert!(
            archives
                .iter()
                .any(|p| p.to_string_lossy().ends_with("-startup.oxbak"))
        );
        let archive = archives
            .iter()
            .find(|p| p.to_string_lossy().ends_with("-managed-Shop.oxbak"))
            .unwrap();
        let recovered = dir.path().join("restored.oxdb");
        vault::restore(archive, &recovered, PASS.as_bytes()).unwrap();
        let db = Database::open_existing(recovered).unwrap();
        assert_eq!(
            db.execute("SELECT id FROM b").unwrap().rows,
            vec![vec![oxigindb::Value::Int(2)]]
        );
        app.catalog.recycle("Shop", false).unwrap();
    }
}
