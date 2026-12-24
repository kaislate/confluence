//! Asks Windows to say when a plugin folder changes, so the folders need not
//! be read again and again to find out that nothing did.

use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification, FILE_NOTIFY_CHANGE_DIR_NAME,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
};
use windows::Win32::System::Threading::WaitForSingleObject;

/// Folders being watched, with everything below them.
pub(super) struct Folders {
    handles: Vec<HANDLE>,
    /// Folders that are not there (yet).
    missing: Vec<PathBuf>,
    /// There is a folder that cannot be watched.
    blind: bool,
}

impl Folders {
    /// Watches `dirs`; one that is not there is watched for appearing.
    pub(super) fn new(dirs: &[PathBuf]) -> Folders {
        let mut out = Folders { handles: Vec::new(), missing: Vec::new(), blind: false };
        for dir in dirs {
            if !dir.is_dir() {
                out.missing.push(dir.clone());
                continue;
            }
            let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
            let what = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE;
            // SAFETY: a zero-terminated path that outlives the call; closed in Drop.
            match unsafe { FindFirstChangeNotificationW(PCWSTR(wide.as_ptr()), true, what) } {
                Ok(h) => out.handles.push(h),
                Err(_) => out.blind = true,
            }
        }
        out
    }

    /// Every folder is watched.
    pub(super) fn all(&self) -> bool {
        !self.blind
    }

    /// Something changed since the last call.
    pub(super) fn changed(&mut self) -> bool {
        let mut any = self.missing.iter().any(|d| d.is_dir());
        for &h in &self.handles {
            // SAFETY: a handle this owns; waiting for no time only looks.
            if unsafe { WaitForSingleObject(h, 0) } == WAIT_OBJECT_0 {
                any = true;
                // SAFETY: as above.
                self.blind |= unsafe { FindNextChangeNotification(h) }.is_err();
            }
        }
        any
    }
}

impl Drop for Folders {
    fn drop(&mut self) {
        for &h in &self.handles {
            // SAFETY: opened in `new`, closed once.
            let _ = unsafe { FindCloseChangeNotification(h) };
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_new_file_deep_in_a_folder_is_a_change() {
        let dir = std::env::temp_dir().join(format!("confluence-watch-{}", std::process::id()));
        let deep = dir.join("Maker").join("Kit");
        std::fs::create_dir_all(&deep).unwrap();
        let mut w = Folders::new(std::slice::from_ref(&dir));
        assert!(w.all());
        assert!(!w.changed(), "nothing yet");
        std::fs::write(deep.join("New.clap"), b"x").unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !w.changed() {
            assert!(std::time::Instant::now() < until, "the change was not reported");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        drop(w);
        std::fs::remove_dir_all(&dir).unwrap();
        let mut w = Folders::new(std::slice::from_ref(&dir));
        assert!(w.all() && !w.changed(), "a folder that is not there");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(w.changed(), "it came");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
