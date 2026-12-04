use std::env;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const MAX_HISTORY_ENTRIES: usize = 10_000;

/// Returns `$XDG_DATA_HOME/selenium` or `~/.local/share/selenium`.
pub fn data_dir() -> Option<PathBuf> {
    if let Some(xdg) = env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("selenium"));
    }
    env::var_os("HOME").filter(|v| !v.is_empty()).map(|home| {
        PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("selenium")
    })
}

/// Atomically writes `content` to `path` via a temporary file in the same directory + `rename`.
pub fn atomic_write(path: &Path, content: &str) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))?;
    fs::create_dir_all(parent)?;

    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("data");
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}", std::process::id()));

    {
        let mut file = File::create(&tmp_path)?;
        file.write_all(content.as_bytes())?;
        file.flush()?;
    }

    fs::rename(&tmp_path, path)
}

/// Command history with persistent storage, Up/Down draft preservation,
/// prefix autosuggestions, and fuzzy search (`Ctrl+R`).
#[derive(Debug)]
pub struct History {
    entries: Vec<String>,
    file_path: Option<PathBuf>,
    nav_index: Option<usize>,
    draft: String,
}

impl Default for History {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl History {
    pub fn in_memory() -> Self {
        Self {
            entries: Vec::new(),
            file_path: None,
            nav_index: None,
            draft: String::new(),
        }
    }

    pub fn load_default() -> Self {
        match data_dir() {
            Some(dir) => Self::load_from(dir.join("history")),
            None => Self::in_memory(),
        }
    }

    pub fn load_from(path: PathBuf) -> Self {
        let mut entries = Vec::new();
        if let Ok(content) = fs::read_to_string(&path) {
            for line in content.lines() {
                if !line.is_empty() {
                    entries.push(line.to_string());
                }
            }
            if entries.len() > MAX_HISTORY_ENTRIES {
                let drain_count = entries.len() - MAX_HISTORY_ENTRIES;
                entries.drain(0..drain_count);
            }
        }
        Self {
            entries,
            file_path: Some(path),
            nav_index: None,
            draft: String::new(),
        }
    }

    pub fn entries(&self) -> &[String] {
        &self.entries
    }

    /// Adds a command to history (skipping empty lines and consecutive duplicates)
    /// and atomically persists to disk if configured.
    pub fn push(&mut self, line: &str) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.entries.last().map(String::as_str) == Some(trimmed) {
            self.reset_navigation();
            return;
        }
        self.entries.push(trimmed.to_string());
        if self.entries.len() > MAX_HISTORY_ENTRIES {
            let drain_count = self.entries.len() - MAX_HISTORY_ENTRIES;
            self.entries.drain(0..drain_count);
        }
        self.reset_navigation();
        let _ = self.save();
    }

    pub fn save(&self) -> io::Result<()> {
        let Some(ref path) = self.file_path else {
            return Ok(());
        };
        let mut out = String::with_capacity(self.entries.len() * 32);
        for entry in &self.entries {
            out.push_str(entry);
            out.push('\n');
        }
        atomic_write(path, &out)
    }

    pub fn reset_navigation(&mut self) {
        self.nav_index = None;
        self.draft.clear();
    }

    /// Moves up (older) in history, saving `current_input` as draft on the first step.
    pub fn navigate_up(&mut self, current_input: &str) -> Option<&str> {
        if self.entries.is_empty() {
            return None;
        }
        match self.nav_index {
            None => {
                self.draft.clear();
                self.draft.push_str(current_input);
                let idx = self.entries.len() - 1;
                self.nav_index = Some(idx);
                Some(&self.entries[idx])
            }
            Some(0) => Some(&self.entries[0]),
            Some(idx) => {
                let next = idx - 1;
                self.nav_index = Some(next);
                Some(&self.entries[next])
            }
        }
    }

    /// Moves down (newer) in history, restoring the saved draft when reaching the bottom.
    pub fn navigate_down(&mut self) -> Option<&str> {
        let idx = self.nav_index?;
        if idx + 1 < self.entries.len() {
            let next = idx + 1;
            self.nav_index = Some(next);
            Some(&self.entries[next])
        } else {
            self.nav_index = None;
            Some(&self.draft)
        }
    }

    /// Returns the ghost-text suffix from the most recent history entry starting with `prefix`.
    pub fn suggest_suffix<'a>(&'a self, prefix: &str) -> Option<&'a str> {
        if prefix.is_empty() {
            return None;
        }
        for entry in self.entries.iter().rev() {
            if let Some(rest) = entry.strip_prefix(prefix)
                && !rest.is_empty()
            {
                return Some(rest);
            }
        }
        None
    }

    /// Fuzzy-searches history entries (most recent first, preferring contiguous substring matches).
    /// Returns matching entries ordered by relevance.
    pub fn fuzzy_search<'a>(&'a self, query: &str) -> Vec<&'a str> {
        if query.is_empty() {
            return self.entries.iter().rev().map(String::as_str).collect();
        }

        let query_lower = query.to_lowercase();
        let mut scored: Vec<(i32, usize, &'a str)> = Vec::new();

        for (idx, entry) in self.entries.iter().enumerate() {
            if let Some(score) = fuzzy_score(entry, &query_lower) {
                scored.push((score, idx, entry.as_str()));
            }
        }

        // Higher score first; on tie, more recent (`idx` larger) first.
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        scored.into_iter().map(|(_, _, s)| s).collect()
    }
}

fn fuzzy_score(candidate: &str, query_lower: &str) -> Option<i32> {
    let cand_lower = candidate.to_lowercase();
    if let Some(pos) = cand_lower.find(query_lower) {
        // Strong bonus for exact substring match; earlier position scores higher.
        let bonus = if pos == 0 { 200 } else { 100 };
        return Some(bonus - (pos as i32).min(50));
    }

    // Subsequence match fallback.
    let mut score = 0i32;
    let mut prev_match: Option<usize> = None;
    let mut cand_chars = cand_lower.char_indices();

    for qch in query_lower.chars() {
        let mut found = None;
        for (pos, cch) in cand_chars.by_ref() {
            if cch == qch {
                found = Some(pos);
                break;
            }
        }
        let pos = found?;
        score += 10;
        if let Some(prev) = prev_match
            && pos == prev + 1
        {
            score += 5;
        }
        prev_match = Some(pos);
    }

    Some(score)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn navigates_up_and_down_preserving_draft() {
        let mut h = History::in_memory();
        h.push("git status");
        h.push("cargo test");
        h.push("cargo test"); // consecutive duplicate ignored

        assert_eq!(h.entries().len(), 2);
        assert_eq!(h.navigate_up("echo hel"), Some("cargo test"));
        assert_eq!(h.navigate_up("ignored"), Some("git status"));
        assert_eq!(h.navigate_down(), Some("cargo test"));
        assert_eq!(h.navigate_down(), Some("echo hel"));
        assert_eq!(h.navigate_down(), None);
    }

    #[test]
    fn suggests_suffix_and_fuzzy_searches() {
        let mut h = History::in_memory();
        h.push("git checkout main");
        h.push("cargo build --release");
        h.push("git commit -m 'init'");

        assert_eq!(h.suggest_suffix("git c"), Some("ommit -m 'init'"));
        assert_eq!(h.suggest_suffix("unknown"), None);

        let results = h.fuzzy_search("cbrel");
        assert_eq!(results, vec!["cargo build --release"]);

        let git_results = h.fuzzy_search("git");
        assert_eq!(git_results[0], "git commit -m 'init'");
        assert_eq!(git_results[1], "git checkout main");
    }

    #[test]
    fn persists_atomically_to_disk() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!("selenium_hist_{}_{nanos}", std::process::id()));
        let path = dir.join("history");

        {
            let mut h = History::load_from(path.clone());
            h.push("ls -la");
            h.push("echo привет");
        }

        let loaded = History::load_from(path);
        assert_eq!(loaded.entries(), &["ls -la", "echo привет"]);

        let _ = fs::remove_dir_all(&dir);
    }
}
