//! Same-volume, no-replace database moves shared by Studio and Web.
use std::{fs::File, os::windows::ffi::OsStrExt, path::Path};

/// Keep the validated source handle locked until the system call completes.
pub(super) fn move_exclusive(from: &Path, to: &Path, _guard: File) -> Result<(), String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }
    let wide = |p: &Path| {
        let mut path = p.as_os_str().encode_wide().collect::<Vec<_>>();
        if path.contains(&0) {
            return Err("Invalid database path.");
        }
        path.push(0);
        Ok(path)
    };
    let from = wide(from)?;
    let to = wide(to)?;
    // SAFETY: Both NUL-terminated UTF-16 buffers remain live for this call.
    // Zero flags prohibit replacing another file or copying across volumes.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(())
}
