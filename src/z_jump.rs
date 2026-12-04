use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::history::{atomic_write, data_dir};

const MAX_Z_ENTRIES: usize = 1_000;

#[derive(Debug, Clone)]
struct ZEntry {
    rank: f64,
    last_access: u64,
}

/// Frecency-based directory jump database (`z`).
///
/// Tracks visited directories by combining visit frequency (`rank`) and recency
/// (`last_access` timestamp), persisted atomically as TSV (`rank\ttimestamp\tpath`).
#[derive(Debug, Default)]
pub struct ZStore {
    entries: HashMap<PathBuf, ZEntry>,
    file_path: Option<PathBuf>,
}

impl ZStore {
    pub fn in_memory() -> Self {
        Self::default()
    }

    pub fn load_default() -> Self {
        match data_dir() {
            Some(dir) => Self::load_from(dir.join("z_frecency")),
            None => Self::in_memory(),
        }
    }

    pub fn load_from(path: PathBuf) -> Self {
        let mut entries = HashMap::new();
        if let Ok(content) = fs::read_to_string(&path) {
            for line in content.lines() {
                let mut parts = line.splitn(3, '\t');
                let (Some(rank_s), Some(ts_s), Some(dir_s)) =
                    (parts.next(), parts.next(), parts.next())
                else {
                    continue;
                };
                if let (Ok(rank), Ok(ts)) = (rank_s.parse::<f64>(), ts_s.parse::<u64>())
                    && rank > 0.0
                    && !dir_s.is_empty()
                {
                    entries.insert(
                        PathBuf::from(dir_s),
                        ZEntry {
                            rank,
                            last_access: ts,
                        },
                    );
                }
            }
        }
        Self {
            entries,
            file_path: Some(path),
        }
    }

    /// Records a visit to `path` and persists the updated database atomically.
    pub fn record(&mut self, path: &Path) {
        let now = now_secs();
        self.record_at(path, now);
    }

    pub fn record_at(&mut self, path: &Path, now: u64) {
        let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let entry = self.entries.entry(canonical).or_insert(ZEntry {
            rank: 0.0,
            last_access: now,
        });
        entry.rank += 1.0;
        entry.last_access = now;

        // Aging: if total rank grows too large, decay all entries slightly.
        let total_rank: f64 = self.entries.values().map(|e| e.rank).sum();
        if total_rank > 9_000.0 || self.entries.len() > MAX_Z_ENTRIES {
            for e in self.entries.values_mut() {
                e.rank *= 0.9;
            }
            self.entries.retain(|_, e| e.rank >= 0.5);
        }

        let _ = self.save();
    }

    pub fn save(&self) -> io::Result<()> {
        let Some(ref path) = self.file_path else {
            return Ok(());
        };
        let mut out = String::with_capacity(self.entries.len() * 48);
        for (dir, entry) in &self.entries {
            out.push_str(&format!(
                "{:.2}\t{}\t{}\n",
                entry.rank,
                entry.last_access,
                dir.to_string_lossy()
            ));
        }
        atomic_write(path, &out)
    }

    /// Finds the best existing directory matching all `query_terms` (case-insensitive
    /// ordered substring match, excluding `current_dir` when another match exists).
    pub fn query(&self, query_terms: &[String], current_dir: Option<&Path>) -> Option<PathBuf> {
        self.query_at(query_terms, current_dir, now_secs())
    }

    pub fn query_at(
        &self,
        query_terms: &[String],
        current_dir: Option<&Path>,
        now: u64,
    ) -> Option<PathBuf> {
        let lowered_terms: Vec<String> = query_terms.iter().map(|t| t.to_lowercase()).collect();
        let mut best: Option<(f64, &PathBuf)> = None;
        let mut fallback_current: Option<(f64, &PathBuf)> = None;

        for (dir, entry) in &self.entries {
            if !dir.is_dir() {
                continue;
            }
            let dir_lower = dir.to_string_lossy().to_lowercase();
            if !matches_terms_in_order(&dir_lower, &lowered_terms) {
                continue;
            }

            let mut score = frecency(entry.rank, entry.last_access, now);
            // Extra boost if the last query term matches the final path component.
            if let Some(last_term) = lowered_terms.last()
                && let Some(basename) = dir.file_name().map(|n| n.to_string_lossy().to_lowercase())
                && basename.contains(last_term.as_str())
            {
                score *= 2.0;
            }

            if current_dir.is_some_and(|cur| cur == dir.as_path()) {
                if fallback_current.is_none_or(|(s, _)| score > s) {
                    fallback_current = Some((score, dir));
                }
                continue;
            }

            if best.is_none_or(|(s, _)| score > s) {
                best = Some((score, dir));
            }
        }

        best.or(fallback_current).map(|(_, p)| p.clone())
    }

    /// Returns top directories sorted by frecency descending.
    pub fn top_entries(&self, limit: usize) -> Vec<(f64, PathBuf)> {
        let now = now_secs();
        let mut items: Vec<(f64, PathBuf)> = self
            .entries
            .iter()
            .filter(|(dir, _)| dir.is_dir())
            .map(|(dir, e)| (frecency(e.rank, e.last_access, now), dir.clone()))
            .collect();
        items.sort_by(|a, b| b.0.total_cmp(&a.0));
        items.truncate(limit);
        items
    }
}

fn matches_terms_in_order(haystack: &str, terms: &[String]) -> bool {
    let mut rest = haystack;
    for term in terms {
        let Some(pos) = rest.find(term.as_str()) else {
            return false;
        };
        rest = &rest[pos + term.len()..];
    }
    true
}

fn frecency(rank: f64, last_access: u64, now: u64) -> f64 {
    let age = now.saturating_sub(last_access);
    let multiplier = if age < 3_600 {
        4.0 // within last hour
    } else if age < 86_400 {
        2.0 // within last day
    } else if age < 604_800 {
        1.0 // within last week
    } else {
        0.5 // older
    };
    rank * multiplier
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    fn unique_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            env::temp_dir().join(format!("selenium_z_{label}_{}_{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn ranks_by_frecency_and_matches_multiple_terms() {
        let base = unique_dir("rank");
        let proj_old = base.join("work/alpha");
        let proj_recent = base.join("personal/alpha_app");
        fs::create_dir_all(&proj_old).unwrap();
        fs::create_dir_all(&proj_recent).unwrap();

        let mut z = ZStore::in_memory();
        let now = 1_000_000;
        // `proj_old` visited 3 times 10 days ago (3 * 0.5 = 1.5).
        for _ in 0..3 {
            z.record_at(&proj_old, now - 864_000);
        }
        // `proj_recent` visited 2 times 10 minutes ago (2 * 4.0 = 8.0).
        z.record_at(&proj_recent, now - 600);
        z.record_at(&proj_recent, now - 300);

        let hit = z
            .query_at(&["alpha".to_string()], None, now)
            .expect("should find match");
        assert_eq!(hit, fs::canonicalize(&proj_recent).unwrap());

        let specific = z
            .query_at(&["work".to_string(), "alpha".to_string()], None, now)
            .expect("should match multi-term");
        assert_eq!(specific, fs::canonicalize(&proj_old).unwrap());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn saves_and_reloads_atomically() {
        let base = unique_dir("persist");
        let target = base.join("target_dir");
        fs::create_dir_all(&target).unwrap();
        let db_path = base.join("z_frecency");

        {
            let mut z = ZStore::load_from(db_path.clone());
            z.record(&target);
        }

        let reloaded = ZStore::load_from(db_path);
        let hit = reloaded
            .query(&["target_dir".to_string()], None)
            .expect("reloaded entry");
        assert_eq!(hit, fs::canonicalize(&target).unwrap());

        let _ = fs::remove_dir_all(&base);
    }
}
