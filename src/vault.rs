//! Authenticated, independently restorable snapshots. The archive is encrypted,
//! the live database is not. Use private folders for temporary files and output.
//! See docs/EncryptedBackups.md for the format and storage requirements.

use crate::{Database, private_file};
use argon2::{Algorithm, Argon2, Block, Params, Version};
use chacha20poly1305::{AeadInOut, KeyInit, Tag, XChaCha20Poly1305, XNonce};
use std::{
    fs::File,
    io::{self, Read, Seek, Write},
    path::Path,
};
use tempfile::{NamedTempFile, TempDir};
use zeroize::Zeroizing;

const MAGIC: &[u8; 8] = b"OXBK\x01\r\n\x1a";
const CHUNK: usize = 1024 * 1024;
const TAG_BYTES: u64 = 16;
const INVALID: &str = "Invalid or incomplete encrypted backup.";
const AUTH: &str = "Backup authentication failed. Check the passphrase and backup file.";
const KDF_ERROR: &str = "Could not derive the backup key.";
const EXISTS: &str = "Destination already exists. Choose a new file name.";
const INTEGRITY: &str = "Snapshot failed database integrity checks.";
type Result<T> = std::result::Result<T, String>;

/// Validate without trimming or changing the passphrase used for encryption.
/// The console and Web use the same UTF-8 byte limits as the Rust API.
pub fn check_passphrase(passphrase: &[u8]) -> Result<()> {
    if !(12..=1024).contains(&passphrase.len())
        || !std::str::from_utf8(passphrase)
            .is_ok_and(|s| !s.trim().is_empty() && !s.contains(['\0', '\r', '\n']))
    {
        return Err(
            "Use a nonblank, single-line UTF-8 backup passphrase of 12 to 1024 bytes.".into(),
        );
    }
    Ok(())
}

// Version 1 fixes the resource costs and chunk size. No unauthenticated
// input controls allocations, KDF parameters or offsets into a buffer.
#[derive(PartialEq)]
struct Header([u8; 48]);

impl Header {
    fn new(len: u64) -> Result<Self> {
        let mut h = Self([0; 48]);
        h.0[..8].copy_from_slice(MAGIC);
        getrandom::fill(&mut h.0[8..40]).map_err(|_| "Cannot obtain backup randomness.")?;
        h.0[40..].copy_from_slice(&len.to_le_bytes());
        h.archive_len()?;
        Ok(h)
    }

    fn len(&self) -> u64 {
        u64::from_le_bytes(self.0[40..].try_into().unwrap())
    }

    fn archive_len(&self) -> Result<u64> {
        let n = self.len();
        if self.0[..8] != MAGIC[..] || n == 0 {
            return Err(INVALID.into());
        }
        let tag_bytes = n.div_ceil(CHUNK as u64) * TAG_BYTES;
        n.checked_add(tag_bytes + self.0.len() as u64)
            .ok_or_else(|| INVALID.to_owned())
    }

    fn read(file: &mut File) -> Result<Self> {
        let mut h = Self([0; 48]);
        file.read_exact(&mut h.0).map_err(read_error)?;
        if file.metadata().map_err(io_error)?.len() != h.archive_len()? {
            return Err(INVALID.into());
        }
        Ok(h)
    }

    fn cipher(&self, passphrase: &[u8]) -> Result<XChaCha20Poly1305> {
        let params = Params::new(65536, 3, 4, Some(32)).map_err(|_| KDF_ERROR)?;
        let mut blocks = Zeroizing::new(Vec::<Block>::new());
        blocks
            .try_reserve_exact(params.block_count())
            .map_err(|_| KDF_ERROR)?;
        blocks.resize(params.block_count(), Block::default());
        let mut key = Zeroizing::new([0u8; 32]);
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into_with_memory(passphrase, &self.0[8..24], &mut *key, &mut *blocks)
            .map_err(|_| KDF_ERROR)?;
        XChaCha20Poly1305::new_from_slice(&*key).map_err(|_| KDF_ERROR.into())
    }

    fn chunks(&self) -> impl Iterator<Item = (XNonce, usize)> + '_ {
        // A 128-bit random file prefix followed by an implicit chunk index.
        // Even a u64::MAX byte input fits well within the counter space.
        let len = self.len();
        (0..len.div_ceil(CHUNK as u64)).map(move |index| {
            let mut nonce = XNonce::default();
            nonce[..16].copy_from_slice(&self.0[24..40]);
            nonce[16..].copy_from_slice(&index.to_be_bytes());
            let bytes = (len - index * CHUNK as u64).min(CHUNK as u64);
            (nonce, bytes as usize)
        })
    }

    fn seal(
        &self,
        cipher: &XChaCha20Poly1305,
        input: &mut impl Read,
        out: &mut impl Write,
    ) -> Result<()> {
        out.write_all(&self.0).map_err(io_error)?;
        let mut block = Zeroizing::new(vec![0u8; CHUNK]);
        for (nonce, size) in self.chunks() {
            let bytes = &mut block[..size];
            input.read_exact(bytes).map_err(io_error)?;
            let tag = cipher
                .encrypt_inout_detached(&nonce, &self.0, (&mut *bytes).into())
                .map_err(|_| "Could not encrypt backup.")?;
            out.write_all(bytes).map_err(io_error)?;
            out.write_all(&tag).map_err(io_error)?;
        }
        check_eof(input)
    }

    fn unseal(
        &self,
        cipher: &XChaCha20Poly1305,
        input: &mut impl Read,
        out: &mut impl Write,
    ) -> Result<()> {
        let mut block = Zeroizing::new(vec![0u8; CHUNK]);
        for (nonce, size) in self.chunks() {
            let bytes = &mut block[..size];
            let mut tag = Tag::default();
            input.read_exact(bytes).map_err(read_error)?;
            input.read_exact(&mut tag).map_err(read_error)?;
            cipher
                .decrypt_inout_detached(&nonce, &self.0, (&mut *bytes).into(), &tag)
                .map_err(|_| AUTH)?;
            // Only authenticated bytes can reach the private staging file.
            out.write_all(bytes).map_err(io_error)?;
        }
        check_eof(input)
    }
}

fn io_error(error: io::Error) -> String {
    format!("Backup file I/O failed. {error}")
}

fn read_error(error: io::Error) -> String {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        INVALID.into()
    } else {
        io_error(error)
    }
}

fn check_eof(input: &mut impl Read) -> Result<()> {
    match input.read(&mut [0]).map_err(io_error)? {
        0 => Ok(()),
        _ => Err(INVALID.into()),
    }
}

fn staging() -> Result<TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("oxigin-vault-").rand_bytes(20);
    #[cfg(unix)]
    {
        use std::{fs::Permissions, os::unix::fs::PermissionsExt};
        builder.permissions(Permissions::from_mode(0o700));
    }
    builder.tempdir().map_err(io_error)
}

fn directory(path: &Path) -> Result<&Path> {
    if path.file_name().is_none() {
        return Err("Choose a destination file name.".into());
    }
    // The final destination is a rename target, so the private-file check on
    // the random staging name cannot reject a stream in this name.
    #[cfg(windows)]
    if path.components().any(
        |c| matches!(c, std::path::Component::Normal(s) if s.as_encoded_bytes().contains(&b':')),
    ) {
        return Err("Alternate data streams are unsupported.".into());
    }
    match path.symlink_metadata() {
        Ok(_) => return Err(EXISTS.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_error(e)),
    }
    Ok(path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new(".")))
}

fn publish(file: NamedTempFile, destination: &Path) -> Result<()> {
    // The existence check is a convenience only. The final filesystem
    // operation must itself reject a competing creator.
    file.persist_noclobber(destination).map_err(|e| {
        if e.error.kind() == io::ErrorKind::AlreadyExists {
            EXISTS.into()
        } else {
            io_error(e.error)
        }
    })?;
    #[cfg(unix)]
    {
        let parent = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        File::open(parent).and_then(|d| d.sync_all()).map_err(
            |_| "Output was published but syncing its directory failed. Check the file.",
        )?;
    }
    Ok(())
}

/// Create and read back an encrypted snapshot at a new path. This operation
/// is synchronous. Call it on a blocking worker in an async application.
pub fn backup(db: &Database, destination: impl AsRef<Path>, passphrase: &[u8]) -> Result<()> {
    check_passphrase(passphrase)?;
    let destination = destination.as_ref();
    let directory = directory(destination)?;
    let mut output = private_file::tempfile_in(directory).map_err(io_error)?;
    // Keep plaintext staging in the local temp area, not the archive folder.
    let work = staging()?;
    let path = work.path().join("snapshot.oxdb");
    db.snapshot(&path).map_err(|_| "Could not create the private snapshot. Check database integrity and temporary disk space.")?;
    Database::verify_file(&path).map_err(|_| INTEGRITY)?;
    let mut input = File::open(&path).map_err(io_error)?;
    let header = Header::new(input.metadata().map_err(io_error)?.len())?;
    let cipher = header.cipher(passphrase)?;
    let encrypted = output.as_file_mut();
    header.seal(&cipher, &mut input, encrypted)?;
    drop(input);
    work.close().map_err(io_error)?;
    encrypted.sync_all().map_err(io_error)?;
    encrypted.rewind().map_err(io_error)?;
    if Header::read(encrypted)? != header {
        return Err(INVALID.into());
    }
    header.unseal(&cipher, encrypted, &mut io::sink())?;
    publish(output, destination)
}

fn authenticate(source: &Path, directory: &Path, passphrase: &[u8]) -> Result<NamedTempFile> {
    check_passphrase(passphrase)?;
    if !source.symlink_metadata().map_err(io_error)?.is_file() {
        return Err("Choose a regular encrypted backup file.".into());
    }
    let mut archive = File::open(source).map_err(io_error)?;
    let header = Header::read(&mut archive)?;
    let cipher = header.cipher(passphrase)?;
    let mut temp = private_file::tempfile_in(directory).map_err(io_error)?;
    header.unseal(&cipher, &mut archive, temp.as_file_mut())?;
    temp.as_file().sync_all().map_err(io_error)?;
    Database::verify_file(temp.path()).map_err(|_| INTEGRITY)?;
    Ok(temp)
}

/// Verify every tag and the decrypted database without publishing a file.
pub fn verify(source: impl AsRef<Path>, passphrase: &[u8]) -> Result<()> {
    let work = staging()?;
    authenticate(source.as_ref(), work.path(), passphrase)?
        .close()
        .map_err(io_error)?;
    work.close().map_err(io_error)
}

/// Authenticate, verify the restored database and publish a new, unencrypted
/// .oxdb. Any existing destination (including a link) is refused.
pub fn restore(
    source: impl AsRef<Path>,
    destination: impl AsRef<Path>,
    passphrase: &[u8],
) -> Result<()> {
    let destination = destination.as_ref();
    let temp = authenticate(source.as_ref(), directory(destination)?, passphrase)?;
    publish(temp, destination)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequence_length_and_header_are_authenticated() {
        let cipher = XChaCha20Poly1305::new_from_slice(&[42; 32]).unwrap();
        let data = vec![7u8; 2 * CHUNK];
        let h = Header::new(data.len() as u64).unwrap();
        let other = Header::new(data.len() as u64).unwrap();
        assert_ne!(&h.0[8..24], &other.0[8..24]);
        assert_ne!(&h.0[24..40], &other.0[24..40]);
        let mut archive = Vec::new();
        h.seal(&cipher, &mut data.as_slice(), &mut archive).unwrap();
        assert_eq!(archive.len() as u64, h.archive_len().unwrap());
        let chunks = &archive[h.0.len()..];
        let (first, second) = chunks.split_at(CHUNK + TAG_BYTES as usize);
        assert!(first != second);
        let check = |header: &Header, mut payload: &[u8]| {
            header.unseal(&cipher, &mut payload, &mut io::sink())
        };
        assert!(check(&h, chunks).is_ok());
        assert!(check(&h, &[second, first].concat()).is_err());
        assert!(check(&h, &[first, first].concat()).is_err());
        assert!(check(&h, first).is_err());
        assert!(check(&h, &[chunks, &[1]].concat()).is_err());
        let mut shortened = Header(h.0);
        shortened.0[40..].copy_from_slice(&(CHUNK as u64).to_le_bytes());
        assert!(check(&shortened, first).is_err());
        assert!(Header::new(0).is_err());
        assert!(Header::new(u64::MAX).is_err());
    }

    #[test]
    fn valid_tags_are_not_enough_to_publish_a_broken_database() {
        let temp = tempfile::tempdir().unwrap();
        let archive = temp.path().join("bad.oxbak");
        let target = temp.path().join("new.oxdb");
        let data = b"not an OxiginDB database";
        let pass = b"temporary fixture only";
        let h = Header::new(data.len() as u64).unwrap();
        let mut out = File::create_new(&archive).unwrap();
        h.seal(&h.cipher(pass).unwrap(), &mut data.as_slice(), &mut out)
            .unwrap();
        drop(out);
        assert_eq!(restore(&archive, &target, pass).unwrap_err(), INTEGRITY);
        assert!(!target.exists());
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
    }

    #[test]
    fn publish_refuses_a_competing_creator() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("race.oxbak");
        let temp = private_file::tempfile_in(directory(&target).unwrap()).unwrap();
        std::fs::write(&target, b"winner").unwrap();
        assert!(publish(temp, &target).is_err());
        assert_eq!(std::fs::read(target).unwrap(), b"winner");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        #[cfg(windows)]
        assert!(directory(&dir.path().join("race.oxbak:stream")).is_err());
    }

    #[test]
    fn malformed_inputs_are_rejected_before_derivation() {
        for value in [
            b"too short".as_slice(),
            &[b' '; 12],
            &[0xff; 20],
            b"bad\rpassphrase",
            &[b'x'; 1025],
        ] {
            assert!(check_passphrase(value).is_err());
        }
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("invalid");
        let mut h = Header::new(17).unwrap();
        for n in [0, 47, 48] {
            std::fs::write(&file, &h.0[..n]).unwrap();
            assert!(Header::read(&mut File::open(&file).unwrap()).is_err());
        }
        h.0[4] += 1;
        assert!(h.archive_len().is_err());
    }
}
