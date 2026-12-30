//! The operating-system calls `carnage` needs, with one name on every platform: the daemon's local socket, dynamic libraries and peak memory.

use std::ffi::c_void;
use std::path::{Path, PathBuf};

#[cfg(unix)]
pub use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
pub use uds_windows::{UnixListener, UnixStream};

/// `path` as reports, baselines and rules spell it: with `/`, so a baseline written on one system holds on another.
pub fn report_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) { text.replace('\\', "/") } else { text.into_owned() }
}

/// Keep a background process started from here from holding this command's output open. Windows hands every inheritable
/// handle to the child, so a caller that reads our output through a pipe would wait for as long as the daemon lives.
pub fn keep_output_from_children() {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        const HANDLE_FLAG_INHERIT: u32 = 1;
        unsafe extern "system" {
            fn SetHandleInformation(handle: *mut c_void, mask: u32, flags: u32) -> i32;
        }
        for handle in [std::io::stdin().as_raw_handle(), std::io::stdout().as_raw_handle(), std::io::stderr().as_raw_handle()] {
            // SAFETY: a standard handle of this process, or null, which the call refuses.
            unsafe { SetHandleInformation(handle.cast(), HANDLE_FLAG_INHERIT, 0) };
        }
    }
}

/// Where Cargo writes the dynamic library of crate `name` inside `dir`.
pub fn dylib_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{}{name}{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX))
}

/// Load a dynamic library. The handle stays valid until [`close_library`].
#[cfg(unix)]
pub fn open_library(path: &Path) -> Result<*mut c_void, String> {
    let cpath = std::ffi::CString::new(path.to_string_lossy().as_bytes()).map_err(|e| format!("dylib path cstr: {e}"))?;
    let handle = unsafe { libc::dlopen(cpath.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if !handle.is_null() {
        return Ok(handle);
    }
    let message = unsafe { libc::dlerror() };
    Err(if message.is_null() {
        "unknown dlopen error".into()
    } else {
        unsafe { std::ffi::CStr::from_ptr(message) }.to_string_lossy().into_owned()
    })
}

/// Address of `name` in a library from [`open_library`]; null when it exports no such symbol.
#[cfg(unix)]
pub fn library_symbol(handle: *mut c_void, name: &std::ffi::CStr) -> *mut c_void {
    unsafe { libc::dlsym(handle, name.as_ptr()) }
}

#[cfg(unix)]
pub fn close_library(handle: *mut c_void) {
    unsafe { libc::dlclose(handle) };
}

/// Peak resident memory of this process, in MB.
#[cfg(unix)]
pub fn peak_rss_mb() -> f64 {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } != 0 {
        return 0.0;
    }
    // On macOS ru_maxrss is in bytes; on Linux it's in kilobytes.
    let per_mb = if cfg!(target_os = "macos") { 1024.0 * 1024.0 } else { 1024.0 };
    usage.ru_maxrss as f64 / per_mb
}

#[cfg(windows)]
mod sys {
    use std::ffi::{c_char, c_void};

    #[repr(C)]
    #[derive(Default)]
    pub struct ProcessMemoryCounters {
        pub cb: u32,
        pub page_fault_count: u32,
        pub peak_working_set_size: usize,
        pub rest: [usize; 7],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn LoadLibraryW(path: *const u16) -> *mut c_void;
        pub fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
        pub fn FreeLibrary(module: *mut c_void) -> i32;
        pub fn GetCurrentProcess() -> *mut c_void;
        pub fn K32GetProcessMemoryInfo(process: *mut c_void, counters: *mut ProcessMemoryCounters, size: u32) -> i32;
    }
}

#[cfg(windows)]
pub fn open_library(path: &Path) -> Result<*mut c_void, String> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let handle = unsafe { sys::LoadLibraryW(wide.as_ptr()) };
    if handle.is_null() { Err(std::io::Error::last_os_error().to_string()) } else { Ok(handle) }
}

#[cfg(windows)]
pub fn library_symbol(handle: *mut c_void, name: &std::ffi::CStr) -> *mut c_void {
    unsafe { sys::GetProcAddress(handle, name.as_ptr()) }
}

#[cfg(windows)]
pub fn close_library(handle: *mut c_void) {
    unsafe { sys::FreeLibrary(handle) };
}

#[cfg(windows)]
pub fn peak_rss_mb() -> f64 {
    let size = std::mem::size_of::<sys::ProcessMemoryCounters>() as u32;
    let mut counters = sys::ProcessMemoryCounters { cb: size, ..Default::default() };
    if unsafe { sys::K32GetProcessMemoryInfo(sys::GetCurrentProcess(), &mut counters, size) } == 0 {
        return 0.0;
    }
    counters.peak_working_set_size as f64 / (1024.0 * 1024.0)
}
