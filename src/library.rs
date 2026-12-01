//! The on-disk library: a single JSON file.

use crate::entry::Entry;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const FORMAT_VERSION: u32 = 1;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Library {
    pub version: u32,
    pub entries: Vec<Entry>,
    /// Citation style id for Pages/cite output (see `cite::catalog`); None = default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    #[serde(skip)]
    path: PathBuf,
    /// File modification time when we last read or wrote it.
    #[serde(skip)]
    mtime: Option<std::time::SystemTime>,
}

fn mtime_of(path: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// `--library` flag, then `$POLYREF_LIBRARY`, then the platform data dir
/// (`~/Library/Application Support/polyref/library.json` on macOS).
pub fn default_path() -> PathBuf {
    if let Ok(p) = std::env::var("POLYREF_LIBRARY")
        && !p.is_empty() {
            return PathBuf::from(p);
        }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("polyref")
        .join("library.json")
}

impl Library {
    pub fn open(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self { version: FORMAT_VERSION, path: path.into(), ..Default::default() });
        }
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading library {}", path.display()))?;
        let mut lib: Library = serde_json::from_str(&text)
            .with_context(|| format!("parsing library {}", path.display()))?;
        if lib.version > FORMAT_VERSION {
            bail!("library was written by a newer polyref (format {})", lib.version);
        }
        lib.path = path.into();
        lib.mtime = mtime_of(path);
        Ok(lib)
    }

    /// Write atomically (temp file + rename) so a crash never leaves a half-written library.
    pub fn save(&mut self) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)? + "\n")?;
        std::fs::rename(&tmp, &self.path)?;
        self.mtime = mtime_of(&self.path);
        Ok(())
    }

    /// True if another process (e.g. the CLI) wrote the file since we last read/wrote it.
    pub fn changed_on_disk(&self) -> bool {
        mtime_of(&self.path) != self.mtime
    }

    pub fn reload(&mut self) -> Result<()> {
        *self = Self::open(&self.path.clone())?;
        Ok(())
    }

    /// Every tag with its entry count.
    pub fn all_tags(&self) -> std::collections::BTreeMap<String, usize> {
        let mut m = std::collections::BTreeMap::new();
        for e in &self.entries {
            for t in &e.tags {
                *m.entry(t.clone()).or_insert(0) += 1;
            }
        }
        m
    }

    /// Every tag with the number of entries that carry it *and* all of
    /// `selected` (i.e. the size of the intersection if it were added).
    /// Tags with no overlap are kept with a count of 0.
    pub fn tag_counts_within(&self, selected: &[String]) -> std::collections::BTreeMap<String, usize> {
        let mut m: std::collections::BTreeMap<String, usize> =
            self.all_tags().into_keys().map(|t| (t, 0)).collect();
        for e in self.entries.iter().filter(|e| selected.iter().all(|t| e.tags.contains(t))) {
            for t in &e.tags {
                *m.get_mut(t).unwrap() += 1;
            }
        }
        m
    }

    /// Replace the entry stored under `old_key` (the new one may have a different key).
    pub fn replace(&mut self, old_key: &str, new: Entry) -> Result<()> {
        if new.key.trim().is_empty() {
            bail!("citation key cannot be empty");
        }
        if new.key != old_key && self.get(&new.key).is_some() {
            bail!("key {:?} already exists", new.key);
        }
        let slot = self.get_mut(old_key).with_context(|| format!("no entry {old_key:?}"))?;
        *slot = new;
        Ok(())
    }

    /// The library's citation style id, or the default.
    pub fn style_id(&self) -> String {
        self.style.clone().unwrap_or_else(|| crate::cite::DEFAULT_STYLE.to_string())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn get(&self, key: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.key == key)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.key == key)
    }

    /// An existing entry describing the same work (same DOI, ISBN or arXiv id).
    pub fn find_duplicate(&self, e: &Entry) -> Option<&Entry> {
        let norm = |s: &str| s.to_ascii_lowercase().replace('-', "");
        let same = |field: &str, a: &Entry, b: &Entry| match (a.get(field), b.get(field)) {
            (Some(x), Some(y)) => norm(x) == norm(y),
            _ => false,
        };
        self.entries
            .iter()
            .find(|x| same("doi", x, e) || same("isbn", x, e) || same("eprint", x, e))
    }

    /// `base`, or `base` + a, b, c... if taken.
    pub fn unique_key(&self, base: &str) -> String {
        if self.get(base).is_none() {
            return base.to_string();
        }
        for suffix in 'a'..='z' {
            let k = format!("{base}{suffix}");
            if self.get(&k).is_none() {
                return k;
            }
        }
        let mut n = 2;
        loop {
            let k = format!("{base}_{n}");
            if self.get(&k).is_none() {
                return k;
            }
            n += 1;
        }
    }

    /// Insert, renaming the key if needed. Returns the final key.
    pub fn insert(&mut self, mut e: Entry) -> String {
        e.key = self.unique_key(&e.key);
        let k = e.key.clone();
        self.entries.push(e);
        k
    }

    pub fn remove(&mut self, key: &str) -> Option<Entry> {
        let i = self.entries.iter().position(|e| e.key == key)?;
        Some(self.entries.remove(i))
    }

    /// Entries matching every given criterion (case-insensitive substring query
    /// over key, author, title, journal and year; all listed tags required).
    pub fn filter<'a>(&'a self, query: Option<&str>, tags: &[String]) -> Vec<&'a Entry> {
        let q = query.map(str::to_lowercase);
        self.entries
            .iter()
            .filter(|e| tags.iter().all(|t| e.tags.contains(t)))
            .filter(|e| match &q {
                None => true,
                Some(q) => {
                    let hay = [
                        Some(e.key.as_str()),
                        e.get("author"),
                        e.get("title"),
                        e.get("journal"),
                        e.get("booktitle"),
                        e.get("year"),
                    ]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_lowercase();
                    q.split_whitespace().all(|w| hay.contains(w))
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn entry(key: &str, doi: &str) -> Entry {
        let mut fields = BTreeMap::new();
        fields.insert("doi".into(), doi.into());
        fields.insert("title".into(), "Graphene".into());
        Entry {
            key: key.into(),
            kind: "article".into(),
            fields,
            tags: Default::default(),
            file: None,
            added: "2026-11-29".into(),
        }
    }

    #[test]
    fn roundtrip_and_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/library.json");
        let mut lib = Library::open(&path).unwrap();
        assert_eq!(lib.insert(entry("geim2007", "10.1/a")), "geim2007");
        assert_eq!(lib.insert(entry("geim2007", "10.1/b")), "geim2007a");
        lib.save().unwrap();

        let lib = Library::open(&path).unwrap();
        assert_eq!(lib.entries.len(), 2);
        assert!(lib.find_duplicate(&entry("x", "10.1/A")).is_some());
        assert!(lib.find_duplicate(&entry("x", "10.1/c")).is_none());
    }

    #[test]
    fn filtering() {
        let mut lib = Library::default();
        let mut e = entry("geim2007", "10.1/a");
        e.tags.insert("2d".into());
        lib.insert(e);
        lib.insert(entry("novoselov2004", "10.1/b"));
        assert_eq!(lib.filter(Some("graphene"), &[]).len(), 2);
        assert_eq!(lib.filter(Some("geim"), &[]).len(), 1);
        assert_eq!(lib.filter(None, &["2d".into()]).len(), 1);
    }

    #[test]
    fn multi_tag_intersection() {
        // 10 papers under A, 20 under B, 3 of them under both.
        let mut lib = Library::default();
        for i in 0..27 {
            let mut e = entry(&format!("p{i}"), &format!("10.1/{i}"));
            if i < 10 {
                e.tags.insert("A".into());
            }
            if i >= 7 {
                e.tags.insert("B".into());
            }
            lib.insert(e);
        }
        let (a, b) = (String::from("A"), String::from("B"));
        assert_eq!(lib.filter(None, std::slice::from_ref(&a)).len(), 10);
        assert_eq!(lib.filter(None, std::slice::from_ref(&b)).len(), 20);
        assert_eq!(lib.filter(None, &[a.clone(), b.clone()]).len(), 3);

        let all = lib.tag_counts_within(&[]);
        assert_eq!((all["A"], all["B"]), (10, 20));
        let within_a = lib.tag_counts_within(std::slice::from_ref(&a));
        assert_eq!((within_a["A"], within_a["B"]), (10, 3));
        let mut lone = entry("lone", "10.1/x");
        lone.tags.insert("C".into());
        lib.insert(lone);
        assert_eq!(lib.tag_counts_within(&[a, b])["C"], 0);
    }
}
