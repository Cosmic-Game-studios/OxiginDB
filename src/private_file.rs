//! Exclusive creation for files that may contain database contents.
//! Never change the permissions of an existing path.

use std::{fs::File, io, path::Path};

/// Open a new private file for reading and writing. Existing names fail.
pub fn create_new(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        // A mount that ignores Unix modes may silently grant wider access.
        // Do not write to it, or try to unlink a potentially substituted path.
        if file.metadata()?.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Filesystem did not preserve private file permissions",
            ));
        }
        Ok(file)
    }
    #[cfg(windows)]
    {
        windows::create(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Private file creation is unavailable on this platform",
        ))
    }
}

/// Stage a private file for publication via a same-directory rename.
pub fn tempfile_in(directory: &Path) -> io::Result<tempfile::NamedTempFile> {
    tempfile::Builder::new().make_in(directory, create_new)
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{
        os::windows::{
            ffi::OsStrExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        path::{Component, Prefix},
        ptr::null_mut,
    };
    use windows_sys::Win32::{
        Foundation::{
            ERROR_NO_TOKEN, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree,
        },
        Security::{
            Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
            *,
        },
        Storage::FileSystem::*,
        System::Threading::{
            GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken,
        },
    };

    fn check(success: i32) -> io::Result<()> {
        if success == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn effective_token() -> io::Result<OwnedHandle> {
        let mut handle = null_mut();
        // SAFETY: Both calls write a new owned token handle on success.
        // Use the thread identity when the caller is impersonating.
        unsafe {
            if OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut handle) == 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() != Some(ERROR_NO_TOKEN as i32) {
                    return Err(err);
                }
                check(OpenProcessToken(
                    GetCurrentProcess(),
                    TOKEN_QUERY,
                    &mut handle,
                ))?;
            }
            Ok(OwnedHandle::from_raw_handle(handle))
        }
    }

    #[repr(C)]
    #[derive(Default)]
    struct User {
        info: TOKEN_USER,
        sid: [u32; SECURITY_MAX_SID_SIZE as usize / 4],
    }

    // TOKEN_USER points into the caller's buffer. Keep it in place until the
    // last use of the SID, even after the token handle has been released.
    fn read_user(user: &mut User) -> io::Result<()> {
        let token = effective_token()?;
        let mut len = 0;
        // SAFETY: User contains an aligned TOKEN_USER followed by SID storage.
        unsafe {
            check(GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                (&raw mut *user).cast(),
                size_of::<User>() as u32,
                &mut len,
            ))
        }
    }

    #[cfg(test)]
    pub(super) fn assert_private(file: &File) {
        let mut user = User::default();
        read_user(&mut user).unwrap();
        // SAFETY: The user buffer remains alive and stationary during verify.
        unsafe { verify(file, user.info.User.Sid).unwrap() }
    }

    pub(super) fn create(path: &Path) -> io::Result<File> {
        // Alternate streams share the base file's security descriptor.
        if path
            .components()
            .any(|c| matches!(c, Component::Normal(s) if s.as_encoded_bytes().contains(&b':')))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Alternate data streams are unsupported",
            ));
        }
        let absolute = std::path::absolute(path)?;
        let mut name: Vec<_> = absolute.as_os_str().encode_wide().collect();
        if name.is_empty() || name.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid file path",
            ));
        }
        // CreateFileW has a legacy path limit unless the path is verbatim.
        // Resolve relative components before adding the extended prefix.
        if name.len() >= 260
            && let Some(Component::Prefix(prefix)) = absolute.components().next()
        {
            match prefix.kind() {
                Prefix::Disk(_) => {
                    name.splice(..0, r"\\?\".encode_utf16());
                }
                Prefix::UNC(..) => {
                    name.splice(..2, r"\\?\UNC\".encode_utf16());
                }
                _ => {}
            }
        }
        name.push(0);
        let mut user = User::default();
        read_user(&mut user)?;
        let mut storage = [0u32; 32]; // DWORD-aligned ACL, one ACE and its SID
        let acl = storage.as_mut_ptr().cast();
        let mut descriptor = SECURITY_DESCRIPTOR::default();
        let sd = (&raw mut descriptor).cast();
        // SAFETY: User, ACL and absolute descriptor remain at stable addresses until
        // CreateFileW has consumed the security attributes synchronously.
        unsafe {
            let sid = user.info.User.Sid;
            check(InitializeAcl(
                acl,
                size_of_val(&storage) as u32,
                ACL_REVISION,
            ))?;
            check(AddAccessAllowedAce(acl, ACL_REVISION, FILE_ALL_ACCESS, sid))?;
            check(InitializeSecurityDescriptor(sd, 1))?;
            check(SetSecurityDescriptorOwner(sd, sid, 0))?;
            check(SetSecurityDescriptorDacl(sd, 1, acl, 0))?;
            check(SetSecurityDescriptorControl(
                sd,
                SE_DACL_PROTECTED,
                SE_DACL_PROTECTED,
            ))?;
            let attributes = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            };
            let handle = CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE | DELETE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                &attributes,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            );
            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let file = File::from_raw_handle(handle);
            if let Err(error) = verify(&file, sid) {
                // Never delete by name on an error path. This handle refers to
                // the empty file that we just created, even after a rename.
                let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
                SetFileInformationByHandle(
                    handle,
                    FileDispositionInfo,
                    (&raw const disposition).cast(),
                    size_of::<FILE_DISPOSITION_INFO>() as u32,
                );
                return Err(error);
            }
            Ok(file)
        }
    }

    // SAFETY: sid must point to a valid SID for the duration of this call.
    unsafe fn verify(file: &File, sid: PSID) -> io::Result<()> {
        let mut owner = null_mut();
        let mut acl = null_mut();
        let mut sd = null_mut();
        // SAFETY: All returned pointers refer to a single LocalFree allocation
        // owned by sd. Only inspect a standard allow ACE after checking its type.
        unsafe {
            let result = GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut acl,
                null_mut(),
                &mut sd,
            );
            if result != 0 {
                return Err(io::Error::from_raw_os_error(result as i32));
            }
            let mut control = 0;
            let mut revision = 0;
            let mut entry = null_mut();
            let private = !owner.is_null() && EqualSid(owner, sid) != 0
                && !acl.is_null() && IsValidAcl(acl) != 0 && (*acl).AceCount == 1
                && GetSecurityDescriptorControl(sd, &mut control, &mut revision) != 0
                && control & SE_DACL_PROTECTED != 0
                && GetAce(acl, 0, &mut entry) != 0
                && (*entry.cast::<ACE_HEADER>()).AceType == 0 // ACCESS_ALLOWED_ACE_TYPE
                && (*entry.cast::<ACE_HEADER>()).AceFlags == 0
                && usize::from((*entry.cast::<ACE_HEADER>()).AceSize)
                    == std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart) + GetLengthSid(sid) as usize
                && (*entry.cast::<ACCESS_ALLOWED_ACE>()).Mask == FILE_ALL_ACCESS
                && EqualSid((&raw mut (*entry.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast(), sid) != 0;
            LocalFree(sd);
            if !private {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Filesystem did not preserve private file permissions",
                ));
            }
            Ok(())
        }
    }
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;
    use crate::Database;
    use std::io::Write;

    fn assert_private(path: &Path) {
        let file = File::options().read(true).write(true).open(path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        #[cfg(windows)]
        windows::assert_private(&file);
    }

    #[test]
    fn no_overwrite_and_private_through_publication() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Données Ω.oxdb");
        let mut staged = tempfile_in(dir.path()).unwrap();
        assert_private(staged.path());
        staged.write_all(b"payload").unwrap();
        drop(staged.persist_noclobber(&path).unwrap());
        assert_private(&path);
        assert_eq!(
            create_new(&path).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"payload");
    }

    #[test]
    fn recovery_archive_and_restored_plaintext_stay_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.oxdb");
        let backup = dir.path().join("archive.oxbak");
        let restored = dir.path().join("restored.oxdb");
        let passphrase = b"temporary test fixture";
        drop(Database::create(&path).unwrap());
        File::options()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"TX")
            .unwrap();
        let db = Database::open_existing(&path).unwrap();
        assert_private(&db.recovered_tail().unwrap().unwrap());
        crate::vault::backup(&db, &backup, passphrase).unwrap();
        assert_private(&backup);
        crate::vault::restore(&backup, &restored, passphrase).unwrap();
        assert_private(&restored);
    }

    #[test]
    fn classic_paged_and_snapshots_reopen_privately() {
        let dir = tempfile::tempdir().unwrap();
        for variant in ["open", "classic", "paged"] {
            let path = dir.path().join(format!("{variant}.oxdb"));
            let copy = dir.path().join(format!("{variant}.copy.oxdb"));
            let db = match variant {
                "open" => Database::open(&path),
                "classic" => Database::create(&path),
                _ => Database::create_paged(&path, 1024 * 1024),
            }
            .unwrap();
            db.execute("CREATE TABLE t(id INTEGER PRIMARY KEY)")
                .unwrap();
            db.snapshot(&copy).unwrap();
            drop(db);
            for created in [path, copy] {
                assert_private(&created);
                let db = Database::open_existing(&created).unwrap();
                db.execute("INSERT INTO t VALUES (1)").unwrap();
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn open_preserves_existing_sharing_and_new_copy_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shared.oxdb");
        let copy = dir.path().join("private.oxdb");
        drop(Database::create(&path).unwrap());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        assert!(Database::create(&path).is_err());
        Database::open(&path).unwrap().snapshot(&copy).unwrap();
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o640);
        assert_private(&copy);
    }

    #[cfg(windows)]
    #[test]
    fn windows_supports_long_database_paths() {
        let dir = tempfile::tempdir().unwrap();
        let subdir = dir.path().join("a".repeat(155)).join("b".repeat(116));
        std::fs::create_dir_all(&subdir).unwrap();
        let path = subdir.join("long.oxdb");
        drop(create_new(&path).unwrap());
        assert_private(&path);
    }

    #[cfg(windows)]
    #[test]
    fn windows_rejects_alternate_streams_and_embedded_nuls() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("base");
        std::fs::write(&path, b"unchanged").unwrap();
        for invalid in ["base:stream", "base\0.oxdb"] {
            assert_eq!(
                create_new(&dir.path().join(invalid)).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        assert_eq!(std::fs::read(&path).unwrap(), b"unchanged");
        assert!(File::open(dir.path().join("base:stream")).is_err());
    }
}
