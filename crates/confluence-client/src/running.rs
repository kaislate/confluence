//! A mark that says "Confluence is running", for the installer to look for:
//! it must not take files away from under a running engine.

/// The name of the mutex. `tools/installer/confluence.iss` knows it too.
pub const NAME: &str = "ConfluenceIsRunning";

// Three calls do not need a dependency in the crate other programs embed.
#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(security: *const std::ffi::c_void, owned: i32, name: *const u16) -> *mut std::ffi::c_void;
    #[cfg(test)]
    fn OpenMutexW(access: u32, inherit: i32, name: *const u16) -> *mut std::ffi::c_void;
    #[cfg(test)]
    fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
}

#[cfg(windows)]
fn wide() -> Vec<u16> {
    NAME.encode_utf16().chain(Some(0)).collect()
}

/// Holds the mark until the process ends. Any number of processes may hold it.
/// Failing changes nothing for the program, so it is not reported.
#[cfg(windows)]
pub fn mark() {
    // SAFETY: the name is NUL-terminated and outlives the call. The handle is
    // left open on purpose: Windows closes it, and with the last one the
    // mutex, when the process ends.
    unsafe { CreateMutexW(std::ptr::null(), 0, wide().as_ptr()) };
}

#[cfg(not(windows))]
pub fn mark() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn the_mark_can_be_seen_and_set_twice() {
        const SYNCHRONIZE: u32 = 0x0010_0000;
        mark();
        mark();
        // SAFETY: a NUL-terminated name; the handle is ours to close.
        unsafe {
            let seen = OpenMutexW(SYNCHRONIZE, 0, wide().as_ptr());
            assert!(!seen.is_null());
            assert_ne!(CloseHandle(seen), 0);
        }
    }

    #[test]
    fn the_installer_looks_for_the_same_name() {
        let script = include_str!("../../../tools/installer/confluence.iss");
        assert!(script.contains(&format!("AppMutex={NAME}")));
    }
}
