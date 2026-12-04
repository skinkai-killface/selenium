use std::collections::HashMap;
use std::env;
use std::path::PathBuf;

/// Returns `$XDG_CONFIG_HOME/selenium/rc` or `~/.config/selenium/rc`.
pub fn rc_file_path() -> Option<PathBuf> {
    if let Some(xdg) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("selenium").join("rc"));
    }
    env::var_os("HOME").filter(|v| !v.is_empty()).map(|home| {
        PathBuf::from(home)
            .join(".config")
            .join("selenium")
            .join("rc")
    })
}

/// Validates a POSIX shell identifier (`[A-Za-z_][A-Za-z0-9_]*`).
pub fn is_valid_identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(b) if b == b'_' || b.is_ascii_alphabetic())
        && bytes.all(|b| b == b'_' || b.is_ascii_alphanumeric())
}

/// Key-value store for shell aliases and live abbreviations.
#[derive(Debug, Default, Clone)]
pub struct NamedMap {
    map: HashMap<String, String>,
}

impl NamedMap {
    pub fn set(&mut self, name: String, value: String) {
        self.map.insert(name, value);
    }

    pub fn remove(&mut self, name: &str) -> bool {
        self.map.remove(name).is_some()
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.map.get(name).map(String::as_str)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.map.contains_key(name)
    }

    pub fn sorted_entries(&self) -> Vec<(&str, &str)> {
        let mut items: Vec<(&str, &str)> = self
            .map
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        items.sort_by(|a, b| a.0.cmp(b.0));
        items
    }
}

pub type AliasMap = NamedMap;
pub type AbbrMap = NamedMap;

/// Directory stack for `pushd` / `popd` / `dirs`.
#[derive(Debug, Default)]
pub struct DirStack {
    stack: Vec<PathBuf>,
}

impl DirStack {
    pub fn push(&mut self, dir: PathBuf) {
        self.stack.push(dir);
    }

    pub fn pop(&mut self) -> Option<PathBuf> {
        self.stack.pop()
    }

    pub fn entries(&self) -> &[PathBuf] {
        &self.stack
    }
}
