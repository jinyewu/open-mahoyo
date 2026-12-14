//! Optional runtime Steamworks playtime bridge (`dlopen` / `LoadLibrary`).
//!
//! No Valve SDK files or headers are bundled in this repository. When enabled, `open-mahoyo`
//! dynamically loads a user-supplied or locally installed `libsteam_api` library from the host's
//! Steam libraries and calls `SteamAPI_InitSafe` with `SteamAppId=2052410` while playing.

use std::ffi::{CStr, c_void};
use std::fs;
use std::path::{Path, PathBuf};
use tracing::info;

/// Steam App ID for *WITCH ON THE HOLY NIGHT*.
pub const MAHOYO_APP_ID: &str = "2052410";

#[cfg(target_os = "macos")]
const LIB_NAME: &str = "libsteam_api.dylib";
#[cfg(all(unix, not(target_os = "macos")))]
const LIB_NAME: &str = "libsteam_api.so";
#[cfg(windows)]
const LIB_NAME: &str = "steam_api64.dll";

type InitFn = unsafe extern "C" fn() -> bool;
type VoidFn = unsafe extern "C" fn();

/// Sets `SteamAppId` / `SteamGameId` once at process startup (before worker threads exist) so
/// any later `dlopen` + `SteamAPI_InitSafe` handshake targets *WITCH ON THE HOLY NIGHT* safely.
pub fn prepare_env() {
    // SAFETY: Called once at the very start of `main()` before any worker threads are spawned.
    unsafe {
        std::env::set_var("SteamAppId", MAHOYO_APP_ID);
        std::env::set_var("SteamGameId", MAHOYO_APP_ID);
    }
}

/// Active Steamworks IPC session; shuts down cleanly on [`Drop`].
pub struct SteamPresence {
    lib: DynLib,
    run_callbacks: Option<VoidFn>,
    shutdown: Option<VoidFn>,
    lib_path: PathBuf,
}

impl SteamPresence {
    /// Attempts to connect to the local running Steam client for App ID [`MAHOYO_APP_ID`].
    ///
    /// Returns `None` silently (logging an `info` line) if no compatible library is found or the
    /// Steam client is not running / declines initialization.
    pub fn connect(explicit_path: Option<&Path>, game_dir: Option<&Path>) -> Option<Self> {
        let candidates = candidate_library_paths(explicit_path, game_dir);
        if candidates.is_empty() {
            info!(
                lib = LIB_NAME,
                "no local Steamworks runtime found; skipping Steam playtime tracking"
            );
            return None;
        }

        for path in candidates {
            let Some(lib) = DynLib::open(&path) else {
                continue;
            };
            let init: Option<InitFn> = unsafe {
                lib.symbol(c"SteamAPI_InitSafe")
                    .or_else(|| lib.symbol(c"SteamAPI_Init"))
            };
            let Some(init) = init else {
                continue;
            };
            let run_callbacks: Option<VoidFn> = unsafe { lib.symbol(c"SteamAPI_RunCallbacks") };
            let shutdown: Option<VoidFn> = unsafe { lib.symbol(c"SteamAPI_Shutdown") };

            let ok = unsafe { init() };
            if ok {
                info!(
                    app_id = MAHOYO_APP_ID,
                    lib = %path.display(),
                    "connected to Steam client for playtime tracking"
                );
                return Some(Self {
                    lib,
                    run_callbacks,
                    shutdown,
                    lib_path: path,
                });
            }
            info!(
                app_id = MAHOYO_APP_ID,
                lib = %path.display(),
                "Steam client did not initialize SteamAPI (Steam not running or app rejected)"
            );
            return None;
        }
        None
    }

    pub fn run_callbacks(&self) {
        if let Some(f) = self.run_callbacks {
            unsafe { f() };
        }
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub fn lib_path(&self) -> &Path {
        &self.lib_path
    }
}

impl Drop for SteamPresence {
    fn drop(&mut self) {
        if let Some(f) = self.shutdown {
            unsafe { f() };
        }
        info!(
            app_id = MAHOYO_APP_ID,
            lib = %self.lib_path.display(),
            "disconnected from Steam client"
        );
        // `self.lib` closes after `SteamAPI_Shutdown`.
        let _ = &self.lib;
    }
}

/// Lists candidate `libsteam_api` library paths in priority order (explicit path first, then
/// game directory on Windows, then installed Steam libraries on this host).
pub fn candidate_library_paths(
    explicit_path: Option<&Path>,
    game_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(path) = explicit_path
        && path.is_file()
    {
        out.push(path.to_path_buf());
    }
    if let Some(dir) = game_dir {
        let direct = dir.join(LIB_NAME);
        if direct.is_file() && !out.contains(&direct) {
            out.push(direct);
        }
    }
    if let Ok(steam) = steamlocate::SteamDir::locate()
        && let Ok(libs) = steam.libraries()
    {
        for lib in libs.flatten() {
            let common = lib.path().join("steamapps/common");
            find_named_file(&common, LIB_NAME, 6, &mut out);
        }
    }
    out
}

fn find_named_file(dir: &Path, target: &str, max_depth: usize, out: &mut Vec<PathBuf>) {
    if max_depth == 0 || out.len() >= 16 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        if kind.is_file() {
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == target)
                && !out.contains(&path)
            {
                out.push(path);
            }
        } else if kind.is_dir() {
            find_named_file(&path, target, max_depth - 1, out);
        }
    }
}

// =============================================================================================
// Minimal platform dynamic loader (zero extra dependencies)
// =============================================================================================

struct DynLib {
    handle: *mut c_void,
}

#[cfg(unix)]
mod sys {
    use std::ffi::{CString, c_char, c_int, c_void};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    const RTLD_LAZY: c_int = 0x1;
    // Darwin defines RTLD_LOCAL as 0x4; on Linux/glibc 0x4 is RTLD_NOLOAD and RTLD_LOCAL is 0x0.
    #[cfg(target_os = "macos")]
    const RTLD_LOCAL: c_int = 0x4;
    #[cfg(all(unix, not(target_os = "macos")))]
    const RTLD_LOCAL: c_int = 0x0;

    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> c_int;
    }

    pub fn open(path: &Path) -> Option<*mut c_void> {
        let cstr = CString::new(path.as_os_str().as_bytes()).ok()?;
        let ptr = unsafe { dlopen(cstr.as_ptr(), RTLD_LAZY | RTLD_LOCAL) };
        (!ptr.is_null()).then_some(ptr)
    }

    pub unsafe fn sym(handle: *mut c_void, name: &std::ffi::CStr) -> *mut c_void {
        unsafe { dlsym(handle, name.as_ptr()) }
    }

    pub unsafe fn close(handle: *mut c_void) {
        unsafe {
            let _ = dlclose(handle);
        }
    }
}

#[cfg(windows)]
mod sys {
    use std::ffi::{CStr, c_char, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(name: *const u16) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, proc_name: *const c_char) -> *mut c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
    }

    pub fn open(path: &Path) -> Option<*mut c_void> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let ptr = unsafe { LoadLibraryW(wide.as_ptr()) };
        (!ptr.is_null()).then_some(ptr)
    }

    pub unsafe fn sym(handle: *mut c_void, name: &CStr) -> *mut c_void {
        unsafe { GetProcAddress(handle, name.as_ptr()) }
    }

    pub unsafe fn close(handle: *mut c_void) {
        unsafe {
            let _ = FreeLibrary(handle);
        }
    }
}

impl DynLib {
    fn open(path: &Path) -> Option<Self> {
        sys::open(path).map(|handle| Self { handle })
    }

    unsafe fn symbol<T: Copy>(&self, name: &CStr) -> Option<T> {
        let ptr = unsafe { sys::sym(self.handle, name) };
        if ptr.is_null() {
            return None;
        }
        Some(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&ptr) })
    }
}

impl Drop for DynLib {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { sys::close(self.handle) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_path_takes_priority_and_nonexistent_is_skipped() {
        let missing = Path::new("/nonexistent/libsteam_api.dylib");
        let list = candidate_library_paths(Some(missing), None);
        assert!(!list.iter().any(|p| p == missing));
    }

    #[test]
    #[ignore = "connects to local running macOS Steam client"]
    fn live_steam_presence_handshake() {
        prepare_env();
        let presence = SteamPresence::connect(None, None).expect("SteamAPI_InitSafe failed");
        presence.run_callbacks();
        eprintln!(
            "connected to Steam app {MAHOYO_APP_ID} via {}",
            presence.lib_path().display()
        );
    }
}
