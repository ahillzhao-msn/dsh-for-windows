//! Windows single-instance guard for the Tauri shell.
//!
//! The named mutex is process-global for one interactive session and is held for
//! the whole lifetime of the primary app. Test runs that intentionally start
//! multiple instances opt out with DSH_TAURI_ALLOW_MULTI=1.
//!
//! The guard is deliberately checked before the host process is spawned so a
//! duplicate launch never starts a second Node host or touches the desktop
//! profile.

#[cfg(windows)]
mod windows {
    use std::{
        ffi::c_void,
        sync::atomic::{AtomicUsize, Ordering},
    };

    type Handle = *mut c_void;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateMutexW(lp_mutex_attributes: *mut c_void, initial_owner: i32, name: *const u16) -> Handle;
        fn GetLastError() -> u32;
        fn CloseHandle(handle: Handle) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn FindWindowW(class_name: *const u16, window_name: *const u16) -> *mut c_void;
        fn ShowWindow(window: *mut c_void, command: i32) -> i32;
        fn IsIconic(window: *mut c_void) -> i32;
        fn SetForegroundWindow(window: *mut c_void) -> i32;
    }

    static INSTANCE_MUTEX: AtomicUsize = AtomicUsize::new(0);
    const ERROR_ALREADY_EXISTS: u32 = 183;
    const SW_SHOW: i32 = 5;
    const SW_RESTORE: i32 = 9;

    pub(super) fn acquire() -> bool {
        let name: Vec<u16> = "Local\\dsh-tauri-desktop-instance\0".encode_utf16().collect();
        unsafe {
            let handle = CreateMutexW(std::ptr::null_mut(), 1, name.as_ptr());
            if handle.is_null() {
                // The guard must never prevent startup when the OS refuses a mutex.
                return true;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                return false;
            }
            INSTANCE_MUTEX.store(handle as usize, Ordering::SeqCst);
            true
        }
    }

    pub(super) fn focus_existing() {
        let title: Vec<u16> = "DeepSeek Harness\0".encode_utf16().collect();
        unsafe {
            let window = FindWindowW(std::ptr::null(), title.as_ptr());
            if window.is_null() {
                return;
            }
            if IsIconic(window) != 0 {
                ShowWindow(window, SW_RESTORE);
            }
            ShowWindow(window, SW_SHOW);
            SetForegroundWindow(window);
        }
    }
}

#[cfg(windows)]
pub(crate) fn acquire() -> bool {
    windows::acquire()
}

#[cfg(not(windows))]
pub(crate) fn acquire() -> bool {
    true
}

#[cfg(windows)]
pub(crate) fn focus_existing() {
    windows::focus_existing()
}

#[cfg(not(windows))]
pub(crate) fn focus_existing() {}
