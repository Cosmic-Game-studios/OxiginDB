//! Windows security channel, installed only in a signed distribution.
//! Trust the embedded Ed25519 public key, never a URL, executable name or
//! install path from the network. Application data is outside the allowlist.
use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const PUBLIC: &str = "271acd04deebd3c7ac1203a8a32d1581e664612adf505e5d75ab2d358f45d784";
const FEED: &str =
    "https://raw.githubusercontent.com/Cosmic-Game-studios/OxiginDB/security-feed/windows-x64.json";
const CHANNEL: &str = "OxiginDB/windows-x64/0.7";
const CURRENT: &str = "oxigin-channel.json";
const NEXT: &str = ".oxigin-pending.json";
const BUNDLE: &str = ".oxigin-pending.bin";
const CHECK: &str = ".oxigin-checked";
const LOCK: &str = ".oxigin-update.lock";
const UPDATER: &str = "OxiginUpdate.exe";
const FILES: [&str; 9] = [
    "oxigindb.exe",
    "OxiginWeb.exe",
    "OxiginStudio.exe",
    "OxiginPG.exe",
    "OxiginMCP.exe",
    "OxiginBridge.exe",
    "OxiginReplica.exe",
    "Benchmark.exe",
    UPDATER,
];
const MAX_INDEX: u64 = 16 * 1024;
const MAX_BINARY: u64 = 96 * 1024 * 1024;
const MAX_BUNDLE: u64 = 256 * 1024 * 1024;
const INTERVAL: Duration = Duration::from_secs(6 * 3600);
type Res<T> = Result<T, String>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    message: String,
    signature: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    channel: String,
    sequence: u64,
    tag: String,
    commit: String,
    issued: u64,
    files: Vec<Binary>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binary {
    name: String,
    size: u64,
    sha256: String,
}

fn decode<const N: usize>(s: &str) -> Res<[u8; N]> {
    if !s.is_ascii() || s.len() != 2 * N {
        return Err("Invalid hex length".into());
    }
    let mut out = [0; N];
    for (i, v) in out.iter_mut().enumerate() {
        *v = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).map_err(|_| "Invalid hex")?;
    }
    Ok(out)
}

fn signed(bytes: &[u8], public: &str) -> Res<Index> {
    if bytes.len() as u64 > MAX_INDEX {
        return Err("Oversized index".into());
    }
    let env: Envelope = serde_json::from_slice(bytes).map_err(|_| "Invalid release envelope")?;
    let key = VerifyingKey::from_bytes(&decode(public)?).map_err(|_| "Invalid release key")?;
    key.verify_strict(
        env.message.as_bytes(),
        &Signature::from_bytes(&decode(&env.signature)?),
    )
    .map_err(|_| "Release signature rejected")?;
    let index: Index =
        serde_json::from_str(&env.message).map_err(|_| "Invalid release metadata")?;
    let base = format!("v{}", env!("CARGO_PKG_VERSION"));
    if index.channel != CHANNEL
        || index.sequence == 0
        || !(index.tag == base || index.tag == format!("{base}-security.{}", index.sequence))
        || decode::<20>(&index.commit).is_err()
        || index.files.len() != FILES.len()
    {
        return Err("Release does not match this channel".into());
    }
    for (f, name) in index.files.iter().zip(FILES) {
        if f.name != name || f.size == 0 || f.size > MAX_BINARY || decode::<32>(&f.sha256).is_err()
        {
            return Err("Invalid executable list".into());
        }
    }
    if index.size() > MAX_BUNDLE {
        return Err("Oversized release".into());
    }
    Ok(index)
}
impl Index {
    fn size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
    fn newer(&self, installed: &Self) -> Res<bool> {
        if self.sequence < installed.sequence
            || self.issued < installed.issued
            || (self.sequence == installed.sequence && self.commit != installed.commit)
        {
            return Err("Older or inconsistent release rejected".into());
        }
        Ok(self.sequence > installed.sequence)
    }
}
fn regular(path: &Path) -> Res<u64> {
    let m = fs::symlink_metadata(path).map_err(|_| "Missing package file")?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return Err("Reparse points are not supported".into());
        }
    }
    if !m.is_file() {
        return Err("Expected a regular file".into());
    }
    Ok(m.len())
}
fn load(dir: &Path, name: &str) -> Res<Index> {
    let path = dir.join(name);
    if regular(&path)? > MAX_INDEX {
        return Err("Oversized metadata".into());
    }
    let raw = fs::read(path).map_err(|_| "Cannot read channel")?;
    signed(&raw, PUBLIC)
}
fn lock_file(dir: &Path, name: &str) -> Res<File> {
    let path = dir.join(name);
    if path
        .try_exists()
        .map_err(|_| "Cannot inspect update lock")?
    {
        regular(&path)?;
    }
    let file = File::options()
        .read(true)
        .write(true)
        .truncate(false)
        .create(true)
        .open(&path)
        .map_err(|_| "Cannot open update lock")?;
    file.try_lock()
        .map_err(|_| "Another update is in progress")?;
    Ok(file)
}

fn digest(mut r: impl Read) -> Res<String> {
    let mut hash = Sha256::new();
    io::copy(&mut r, &mut hash).map_err(|_| "Cannot hash executable")?;
    Ok(format!("{:x}", hash.finalize()))
}
fn matches(path: &Path, spec: &Binary) -> bool {
    regular(path) == Ok(spec.size)
        && File::open(path)
            .ok()
            .and_then(|f| digest(f.take(spec.size + 1)).ok())
            .is_some_and(|s| s == spec.sha256)
}
fn verify_bundle(mut reader: impl Read, index: &Index) -> Res<()> {
    for spec in &index.files {
        let mut part = reader.by_ref().take(spec.size);
        if digest(&mut part)? != spec.sha256 || part.limit() != 0 {
            return Err("Update content mismatch".into());
        }
    }
    if reader.read(&mut [0]).ok() != Some(0) {
        return Err("Unexpected data after update".into());
    }
    Ok(())
}
fn store(
    dir: &Path,
    name: &str,
    mut source: impl Read,
    bytes: u64,
    verify: impl FnOnce(&File) -> Res<()>,
) -> Res<()> {
    let path = dir.join(name);
    if path.try_exists().map_err(|_| "Cannot inspect target")? {
        regular(&path)?;
    }
    let mut f = tempfile::NamedTempFile::new_in(dir).map_err(|_| "Cannot stage update")?;
    if io::copy(&mut source.by_ref().take(bytes + 1), &mut f).map_err(|_| "Cannot write update")?
        != bytes
    {
        return Err("Incomplete or oversized download".into());
    }
    f.flush()
        .and_then(|()| f.as_file().sync_all())
        .map_err(|_| "Cannot sync update")?;
    verify(&File::open(f.path()).map_err(|_| "Cannot verify staged file")?)?;
    f.persist(path).map_err(|_| "File busy or unavailable")?;
    Ok(())
}
fn stage(dir: &Path, index: &Index, raw: &[u8], stream: impl Read) -> Res<()> {
    store(dir, BUNDLE, stream, index.size(), |f| {
        verify_bundle(f, index)
    })?;
    store(dir, NEXT, raw, raw.len() as u64, |_| Ok(()))
}

// A crash can leave a mix of old and new programs, never a partial executable.
// Keep both signed indexes until every target matches, then advance the floor.
fn apply(dir: &Path, old: &Index, new: &Index) -> Res<Vec<String>> {
    if !new.newer(old)? {
        return Err("Pending release is not newer".into());
    }
    let bundle = dir.join(BUNDLE);
    if regular(&bundle)? != new.size() {
        return Err("Missing staged package".into());
    }
    let mut archive = File::open(&bundle).map_err(|_| "Cannot read pending package")?;
    use std::io::{Seek, SeekFrom};
    verify_bundle(&archive, new)?;
    // Refuse to overwrite local builds, renamed files or unrelated executables.
    let mut needed = Vec::new();
    for (before, after) in old.files.iter().zip(&new.files) {
        let path = dir.join(&before.name);
        let same = matches(&path, after);
        if !same && !matches(&path, before) {
            return Err(format!(
                "{} is missing or locally modified. Reinstall the official package.",
                before.name
            ));
        }
        needed.push(!same);
    }
    let mut busy = Vec::new();
    let mut offset = 0;
    for (after, replace) in new.files.iter().zip(needed) {
        if replace {
            archive
                .seek(SeekFrom::Start(offset))
                .map_err(|_| "Update seek failed")?;
            let result = store(
                dir,
                &after.name,
                (&mut archive).take(after.size),
                after.size,
                |f| {
                    if digest(f)? != after.sha256 {
                        return Err("File digest changed".into());
                    }
                    Ok(())
                },
            );
            match result {
                Err(s) if s == "File busy or unavailable" => busy.push(after.name.clone()),
                Err(s) => return Err(s),
                Ok(()) => {}
            }
        }
        offset += after.size;
    }
    drop(archive);
    if busy.is_empty() {
        fs::rename(dir.join(NEXT), dir.join(CURRENT))
            .map_err(|_| "Cannot commit release metadata")?;
        let _ = fs::remove_file(bundle);
    }
    Ok(busy)
}

fn get(url: &str, seconds: u64) -> Res<impl Read> {
    let agent = ureq::AgentBuilder::new()
        .https_only(true)
        .redirects(4)
        .timeout_connect(Duration::from_secs(10))
        .timeout(Duration::from_secs(seconds))
        .build();
    let response = agent
        .get(url)
        .set("User-Agent", "OxiginDB security updates")
        .call()
        .map_err(|_| "Could not reach the security channel via HTTPS")?;
    if response.status() != 200 {
        return Err("Unexpected update response".into());
    }
    Ok(response.into_reader())
}

fn recent(dir: &Path) -> bool {
    dir.join(CHECK)
        .symlink_metadata()
        .ok()
        .filter(|m| m.is_file())
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|d| d < INTERVAL)
}
fn note_checked(dir: &Path) {
    let _ = store(dir, CHECK, &b"ok\n"[..], 3, |_| Ok(()));
}
fn check(dir: &Path, mode: &str) -> Res<String> {
    let _guard = lock_file(dir, LOCK)?;
    let mut current = load(dir, CURRENT)?;
    if mode == "--verify" {
        for file in &current.files {
            if !matches(&dir.join(&file.name), file) {
                return Err(format!(
                    "{} differs from the signed release. Check for pending updates.",
                    file.name
                ));
            }
        }
        return Ok(format!(
            "Verified {} executables for {} (sequence {})",
            current.files.len(),
            current.tag,
            current.sequence
        ));
    }
    if dir
        .join(NEXT)
        .try_exists()
        .map_err(|_| "Cannot check pending state")?
    {
        let next = load(dir, NEXT)?;
        if mode == "--check" {
            return Ok(format!("Signed update pending: {}", next.tag));
        }
        let busy = apply(dir, &current, &next)?;
        if !busy.is_empty() {
            return Ok(format!(
                "Waiting for applications to close: {}",
                busy.join(", ")
            ));
        }
        current = next;
    }
    if mode == "--automatic" && recent(dir) {
        return Ok("Checked recently".into());
    }
    let mut raw = Vec::new();
    get(FEED, 25)?
        .take(MAX_INDEX + 1)
        .read_to_end(&mut raw)
        .map_err(|_| "Cannot read release index")?;
    let latest = signed(&raw, PUBLIC)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "Invalid clock")?
        .as_secs();
    if latest.issued > now + 3600 {
        return Err("Release timestamp is in the future".into());
    }
    if !latest.newer(&current)? {
        note_checked(dir);
        return Ok(format!(
            "Current signed release: {} ({})",
            current.tag, current.commit
        ));
    }
    if mode == "--check" {
        return Ok(format!("Signed update available: {}", latest.tag));
    }
    let url = format!(
        "https://github.com/Cosmic-Game-studios/OxiginDB/releases/download/{}/OxiginDB-Windows-x64.update",
        latest.tag
    );
    stage(dir, &latest, &raw, get(&url, 180)?)?;
    note_checked(dir);
    let busy = apply(dir, &current, &latest)?;
    if busy.is_empty() {
        Ok(format!("Installed {}", latest.tag))
    } else {
        Ok(format!(
            "Waiting for applications to close: {}",
            busy.join(", ")
        ))
    }
}

pub fn run(mode: &str) -> Res<String> {
    if !matches!(mode, "--apply" | "--check" | "--automatic" | "--verify") {
        return Err("Use --check or --apply".into());
    }
    if !cfg!(all(windows, target_arch = "x86_64")) {
        return Err("The package channel requires Windows x64".into());
    }
    let exe = std::env::current_exe().map_err(|_| "Cannot locate installation")?;
    let dir = exe.parent().ok_or("Missing application directory")?;
    if mode == "--automatic" && disabled(dir) {
        return Ok("Automatic updates disabled".into());
    }
    let _worker = if mode == "--automatic" {
        Some(lock_file(dir, ".oxigin-worker.lock")?)
    } else {
        None
    };
    let mut status = check(dir, mode)?;
    // The Windows loader may keep an executable mapped. Retry only a signed
    // pending set. Never stop a database or force an application to restart.
    if mode == "--automatic" {
        for _ in 0..720 {
            if !status.starts_with("Waiting for applications")
                || status.ends_with(": OxiginUpdate.exe")
                || disabled(dir)
            {
                break;
            }
            std::thread::sleep(Duration::from_secs(30));
            if !dir.join(NEXT).is_file() {
                break;
            }
            // Skip re-hashing a large package until at least one blocked image
            // becomes writable. Only try fixed allowlisted names.
            if FILES.iter().any(|name| {
                *name != UPDATER
                    && status.contains(name)
                    && regular(&dir.join(name)).is_ok()
                    && File::options().write(true).open(dir.join(name)).is_ok()
            }) {
                status = check(dir, mode)?;
            }
        }
    }
    Ok(status)
}

fn disabled(dir: &Path) -> bool {
    std::env::var_os("OXIGIN_NO_UPDATES").is_some() || dir.join("oxigin-updates.off").exists()
}

// Only official Windows packages contain a signed index. A loose binary,
// source build or CLI --version call must not start a helper or touch the network.
#[cfg(all(windows, target_arch = "x86_64"))]
pub fn start() {
    use std::env;
    if env::var_os("OXIGIN_NO_UPDATES").is_some()
        || env::args_os().skip(1).any(|a| {
            a == "--version" || a == "--help" || a == "--generate-key" || a == "--generate-token"
        })
    {
        return;
    }
    let Ok(exe) = env::current_exe() else { return };
    let Some(dir) = exe.parent() else { return };
    if disabled(dir) || !dir.join(CURRENT).is_file() {
        return;
    }
    let dir = dir.to_owned();
    // Even a short-lived CLI process can start a due check. No network I/O
    // occurs on the application's own thread.
    if dir.join(NEXT).exists() || !recent(&dir) {
        let _ = launch(&dir);
    }
    let _ = std::thread::Builder::new()
        .name("oxigin-channel".into())
        .spawn(move || {
            loop {
                std::thread::sleep(INTERVAL);
                if disabled(&dir) {
                    break;
                }
                if dir.join(NEXT).exists() || !recent(&dir) {
                    let _ = launch(&dir);
                }
            }
        });
}
#[cfg(all(windows, target_arch = "x86_64"))]
fn launch(dir: &Path) -> Res<()> {
    use std::os::windows::process::CommandExt;
    let unique = lock_file(dir, ".oxigin-worker.lock")?;
    let guard = lock_file(dir, LOCK)?;
    let mut current = load(dir, CURRENT)?;
    let helper = dir.join(UPDATER);
    if dir
        .join(NEXT)
        .try_exists()
        .map_err(|_| "Cannot inspect pending state")?
    {
        let pending = load(dir, NEXT)?;
        apply(dir, &current, &pending)?;
        if matches(&helper, pending.files.last().unwrap()) {
            current = pending
        }
    }
    // Hold a read-only sharing handle until CreateProcess has opened the image.
    use std::os::windows::fs::OpenOptionsExt;
    let handle = File::options()
        .read(true)
        .share_mode(1)
        .open(&helper)
        .map_err(|_| "Cannot open updater")?;
    if !matches(&helper, current.files.last().unwrap()) {
        return Err("Updater digest mismatch".into());
    }
    drop(guard);
    drop(unique);
    let mut process = std::process::Command::new(helper);
    process
        .arg("--automatic")
        .env_clear()
        .current_dir(dir)
        .creation_flags(0x08000000);
    for name in [
        "SystemRoot",
        "WINDIR",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "LOCALAPPDATA",
    ] {
        if let Some(value) = std::env::var_os(name) {
            process.env(name, value);
        }
    }
    let null = std::process::Stdio::null;
    let child = process
        .stdin(null())
        .stdout(null())
        .stderr(null())
        .spawn()
        .map_err(|_| "Cannot start updater")?;
    drop(handle);
    drop(child); // Windows releases our handle. The helper owns its own lifetime.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;
    use std::fmt::Write as _;
    fn hex(v: &[u8]) -> String {
        let mut s = String::new();
        for b in v {
            write!(s, "{b:02x}").unwrap();
        }
        s
    }
    fn fixture(seq: u64) -> (Vec<u8>, Vec<u8>, String) {
        let key = SigningKey::from_bytes(&[23; 32]);
        let mut data = Vec::new();
        let files = FILES
            .iter()
            .map(|name| {
                let part = format!("fixture_{seq}_{name}");
                data.extend_from_slice(part.as_bytes());
                json!({"name":name, "size":part.len(),"sha256":digest(part.as_bytes()).unwrap()})
            })
            .collect::<Vec<_>>();
        let msg =
            json!({"channel":CHANNEL,"sequence":seq,"issued":100+seq,"commit":"ab".repeat(20),
            "tag":format!("v{}",env!("CARGO_PKG_VERSION")),"files":files})
            .to_string();
        let signature = hex(&key.sign(msg.as_bytes()).to_bytes());
        let index = json!({"message":msg,"signature":signature}).to_string();
        (
            index.into_bytes(),
            data,
            hex(key.verifying_key().as_bytes()),
        )
    }
    #[test]
    fn rejects_wrong_key_tampering_rollback_and_incomplete_payloads() {
        let (raw, pack, key) = fixture(2);
        let release = signed(&raw, &key).unwrap();
        assert!(signed(&raw, PUBLIC).is_err());
        let changed = String::from_utf8(raw)
            .unwrap()
            .replace("OxiginWeb", "OtherFile");
        assert!(signed(changed.as_bytes(), &key).is_err());
        assert!(
            signed(&fixture(1).0, &key)
                .unwrap()
                .newer(&release)
                .is_err()
        );
        assert!(verify_bundle(&pack[..pack.len() - 1], &release).is_err());
        let mut longer = pack.clone();
        longer.push(0);
        assert!(verify_bundle(&longer[..], &release).is_err());
        let mut damaged = pack;
        damaged[0] ^= 1;
        assert!(verify_bundle(&damaged[..], &release).is_err());
    }
    #[cfg(windows)]
    #[test]
    fn in_use_executable_is_retried_after_close() {
        use std::os::windows::fs::OpenOptionsExt;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let (prior, _, key) = fixture(1);
        let (raw, pack, _) = fixture(2);
        let before = signed(&prior, &key).unwrap();
        let next = signed(&raw, &key).unwrap();
        fs::write(dir.join(CURRENT), &prior).unwrap();
        for file in FILES {
            fs::write(dir.join(file), format!("fixture_1_{file}")).unwrap()
        }
        stage(dir, &next, &raw, &pack[..]).unwrap();
        let open = File::options()
            .read(true)
            .share_mode(1)
            .open(dir.join(FILES[0]))
            .unwrap();
        assert_eq!(apply(dir, &before, &next).unwrap(), [FILES[0]]);
        assert_eq!(fs::read(dir.join(CURRENT)).unwrap(), prior);
        assert!(matches(&dir.join(FILES[0]), &before.files[0]));
        drop(open);
        assert!(apply(dir, &before, &next).unwrap().is_empty());
        assert_eq!(fs::read(dir.join(CURRENT)).unwrap(), raw);
    }

    #[test]
    fn incomplete_update_recovers_and_does_not_replace_unrelated_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let (prior, _, key) = fixture(1);
        let (raw, pack, _) = fixture(2);
        let before = signed(&prior, &key).unwrap();
        let next = signed(&raw, &key).unwrap();
        fs::write(dir.join(CURRENT), prior).unwrap();
        for file in FILES {
            fs::write(dir.join(file), format!("fixture_1_{file}")).unwrap()
        }
        fs::write(dir.join("notes.oxdb"), "private").unwrap();
        stage(dir, &next, &raw, &pack[..]).unwrap();
        let edited = dir.join(FILES[3]);
        fs::write(&edited, "custom").unwrap();
        assert!(apply(dir, &before, &next).is_err());
        assert!(matches(&dir.join(FILES[0]), &before.files[0]));
        fs::write(edited, format!("fixture_2_{}", FILES[3])).unwrap();
        assert!(apply(dir, &before, &next).unwrap().is_empty());
        for f in &next.files {
            assert!(matches(&dir.join(&f.name), f))
        }
        assert_eq!(fs::read(dir.join(CURRENT)).unwrap(), raw);
        assert_eq!(fs::read(dir.join("notes.oxdb")).unwrap(), b"private");
        assert!(!dir.join(BUNDLE).exists());
    }
}
