use std::collections::HashMap;
use std::env;
use std::ffi::{CString, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Caches executable lookups from `$PATH` while preserving directory precedence.
///
/// Automatically invalidates and rebuilds when `std::env::var_os("PATH")` changes,
/// and falls back to scanning `$PATH` on cache misses or stale entries.
#[derive(Debug, Default)]
pub struct PathCache {
    cached_path: Option<OsString>,
    entries: HashMap<String, PathBuf>,
}

impl PathCache {
    pub fn new() -> Self {
        let mut cache = Self::default();
        cache.sync_with_env();
        cache
    }

    /// Resolves a command name to its executable path using `$PATH`.
    ///
    /// Returns `None` if `program` contains `/` (direct path, should not use `$PATH`)
    /// or if no executable file with that name is found in `$PATH`.
    pub fn resolve(&mut self, program: &str) -> Option<PathBuf> {
        if program.is_empty() || program.contains('/') {
            return None;
        }

        self.sync_with_env();

        if let Some(cached) = self.entries.get(program) {
            if is_executable_file(cached) {
                return Some(cached.clone());
            }
            // Cached binary disappeared or lost execute permission; drop and rescan.
            self.entries.remove(program);
        }

        // Cache miss or invalidated entry: fallback scan across `$PATH` in priority order.
        let path_env = self.cached_path.as_ref()?;
        if let Some(found) = scan_single_command(path_env, program) {
            self.entries.insert(program.to_string(), found.clone());
            return Some(found);
        }

        None
    }

    /// Clears the cache and forces a rebuild on next lookup.
    pub fn invalidate(&mut self) {
        self.cached_path = None;
        self.entries.clear();
    }

    /// Fast O(1) lookup for live command highlighting without scanning `$PATH` on every keystroke.
    pub fn has_command(&self, program: &str) -> bool {
        if program.is_empty() {
            return false;
        }
        if program.contains('/') {
            return is_executable_file(Path::new(program));
        }
        self.entries.contains_key(program)
    }

    /// Collects cached command names starting with `prefix` for Tab completion.
    pub fn commands_with_prefix(&self, prefix: &str, out: &mut Vec<String>) {
        for name in self.entries.keys() {
            if name.starts_with(prefix) {
                out.push(name.clone());
            }
        }
    }

    /// Checks whether `$PATH` has changed; if so, clears and rebuilds the cache.
    fn sync_with_env(&mut self) {
        let current_path = env::var_os("PATH");
        if self.cached_path == current_path {
            return;
        }

        self.entries.clear();
        if let Some(ref path_os) = current_path {
            self.populate_from_path(path_os);
        }
        self.cached_path = current_path;
    }

    fn populate_from_path(&mut self, path_os: &OsString) {
        for dir in env::split_paths(path_os) {
            let Ok(read_dir) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in read_dir.flatten() {
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                // First directory in `$PATH` has highest priority: skip if already cached.
                if self.entries.contains_key(&name) {
                    continue;
                }
                let full_path = entry.path();
                if is_executable_file(&full_path) {
                    self.entries.insert(name, full_path);
                }
            }
        }
    }
}

fn scan_single_command(path_os: &OsString, program: &str) -> Option<PathBuf> {
    for dir in env::split_paths(path_os) {
        let candidate = dir.join(program);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Returns true if `path` resolves to a regular file (following symlinks)
/// and is executable by the current user (`access(path, X_OK) == 0`).
pub fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `c_path` is a valid NUL-terminated path string.
    unsafe { libc::access(c_path.as_ptr(), libc::X_OK) == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    // Serialize tests that mutate process-wide `PATH`.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn unique_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "selenium_pathcache_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_file(path: &Path, executable: bool) {
        fs::write(path, "#!/bin/sh\necho ok\n").unwrap();
        let mode = if executable { 0o755 } else { 0o644 };
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn respects_priority_order_and_skips_non_executable() {
        let _guard = ENV_LOCK.lock().unwrap();
        let old_path = env::var_os("PATH");

        let dir1 = unique_dir("p1");
        let dir2 = unique_dir("p2");

        // `tool` in dir1 is NOT executable, in dir2 IS executable -> must pick dir2.
        write_file(&dir1.join("tool"), false);
        write_file(&dir2.join("tool"), true);

        // `prio` is executable in both -> must pick dir1 (first in PATH).
        write_file(&dir1.join("prio"), true);
        write_file(&dir2.join("prio"), true);

        let joined = env::join_paths([&dir1, &dir2]).unwrap();
        unsafe { env::set_var("PATH", &joined) };

        let mut cache = PathCache::new();
        assert_eq!(cache.resolve("tool"), Some(dir2.join("tool")));
        assert_eq!(cache.resolve("prio"), Some(dir1.join("prio")));
        assert_eq!(cache.resolve("./prio"), None);

        // Fallback scan on cache miss when a new binary appears after cache init.
        write_file(&dir1.join("fresh_bin"), true);
        assert_eq!(cache.resolve("fresh_bin"), Some(dir1.join("fresh_bin")));

        // Restore PATH.
        match old_path {
            Some(p) => unsafe { env::set_var("PATH", p) },
            None => unsafe { env::remove_var("PATH") },
        }
        let _ = fs::remove_dir_all(&dir1);
        let _ = fs::remove_dir_all(&dir2);
    }

    #[test]
    fn invalidates_immediately_when_path_changes() {
        let _guard = ENV_LOCK.lock().unwrap();
        let old_path = env::var_os("PATH");

        let dir1 = unique_dir("inv1");
        let dir2 = unique_dir("inv2");
        write_file(&dir1.join("mycmd"), true);
        write_file(&dir2.join("mycmd"), true);

        unsafe { env::set_var("PATH", &dir1) };
        let mut cache = PathCache::new();
        assert_eq!(cache.resolve("mycmd"), Some(dir1.join("mycmd")));

        // Change PATH -> cache must invalidate and resolve from dir2.
        unsafe { env::set_var("PATH", &dir2) };
        assert_eq!(cache.resolve("mycmd"), Some(dir2.join("mycmd")));

        match old_path {
            Some(p) => unsafe { env::set_var("PATH", p) },
            None => unsafe { env::remove_var("PATH") },
        }
        let _ = fs::remove_dir_all(&dir1);
        let _ = fs::remove_dir_all(&dir2);
    }
}
