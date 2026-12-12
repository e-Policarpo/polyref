//! The on-disk library: a single JSON file.
//!
//! PDF paths inside the library's folder are stored relative to it, so a
//! library kept in a synced folder (iCloud Drive) works on every device that
//! syncs it. In memory every path is absolute; conversion happens only in
//! `open` and `save`. Which library a device uses is a per-device setting
//! (`config.json` in `data_dir()`), never synced.

use crate::entry::Entry;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// 2: `file` may be relative to the library's folder.
const FORMAT_VERSION: u32 = 2;

/// File name of a library moved into a folder of the user's choosing.
pub const LIBRARY_FILE_NAME: &str = "Polyref Library.json";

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

/// Per-device settings and data (`~/Library/Application Support/polyref` on
/// macOS): config, update preferences, user CSL styles. Never synced.
pub fn data_dir() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("polyref")
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Config {
    /// Library file chosen with `polyref library move/use`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    library: Option<PathBuf>,
}

fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

fn load_config() -> Config {
    std::fs::read(config_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// The library file chosen on this device, if any.
pub fn configured_path() -> Option<PathBuf> {
    load_config().library
}

/// Remember `path` as this device's library (None = back to the default).
pub fn set_configured_path(path: Option<&Path>) -> Result<()> {
    let mut c = load_config();
    c.library = path.map(Path::to_path_buf);
    std::fs::create_dir_all(data_dir())?;
    std::fs::write(config_path(), serde_json::to_string_pretty(&c)? + "\n")?;
    Ok(())
}

/// Where the library lives when nothing was configured.
pub fn builtin_path() -> PathBuf {
    data_dir().join("library.json")
}

/// `$POLYREF_LIBRARY`, then the library chosen with `polyref library move/use`,
/// then `data_dir()/library.json`. (The CLI's `--library` flag overrides all.)
pub fn default_path() -> PathBuf {
    if let Ok(p) = std::env::var("POLYREF_LIBRARY")
        && !p.is_empty() {
            return PathBuf::from(p);
        }
    configured_path().unwrap_or_else(builtin_path)
}

/// `path` itself if it is a file (or ends in .json), else `path/Polyref Library.json`.
pub fn library_file_in(path: &Path) -> PathBuf {
    if path.is_dir() { path.join(LIBRARY_FILE_NAME) } else { path.to_path_buf() }
}

/// Where each entry's PDF stands, for `polyref library`.
#[derive(Debug, Default)]
pub struct FileStats {
    /// PDFs inside the library folder (available wherever the folder syncs).
    pub inside: usize,
    /// Keys whose PDF lives outside the library folder (this device only).
    pub outside: Vec<String>,
    /// Keys whose PDF path does not exist on this device.
    pub missing: Vec<String>,
    pub without_pdf: usize,
}

#[derive(Debug, Default)]
pub struct MoveReport {
    pub path: PathBuf,
    /// PDFs copied into `<dir>/PDFs` (with `copy_pdfs`).
    pub copied: usize,
    /// Keys whose PDF stays outside the new folder.
    pub outside: Vec<String>,
}

impl Library {
    pub fn open(path: &Path) -> Result<Self> {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let path = path.as_path();
        if !path.exists() {
            return Ok(Self { version: FORMAT_VERSION, path: path.into(), ..Default::default() });
        }
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading library {}", path.display()))?;
        let mut lib: Library = serde_json::from_str(&text)
            .with_context(|| format!("parsing library {}", path.display()))?;
        if lib.version > FORMAT_VERSION {
            bail!("library was written by a newer polyref (format {}); update polyref", lib.version);
        }
        lib.path = path.into();
        lib.mtime = mtime_of(path);
        let root = lib.root();
        for e in &mut lib.entries {
            if let Some(f) = &e.file
                && f.is_relative() {
                    e.file = Some(root.join(f));
                }
        }
        Ok(lib)
    }

    /// Write atomically (temp file + rename) so a crash never leaves a half-written library.
    pub fn save(&mut self) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let roots = self.roots();
        let mut out = self.clone();
        out.version = FORMAT_VERSION;
        for e in &mut out.entries {
            if let Some(rel) = e.file.as_deref().and_then(|f| relative_to(&roots, f)) {
                e.file = Some(rel);
            }
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&out)? + "\n")?;
        std::fs::rename(&tmp, &self.path)?;
        self.version = FORMAT_VERSION;
        self.mtime = mtime_of(&self.path);
        Ok(())
    }

    /// The folder relative PDF paths are resolved against: the library file's folder.
    pub fn root(&self) -> PathBuf {
        self.path.parent().map(Path::to_path_buf).unwrap_or_default()
    }

    /// The root as written and canonicalized (they differ through symlinks,
    /// e.g. /var vs /private/var).
    fn roots(&self) -> Vec<PathBuf> {
        let root = self.root();
        let mut v = vec![root.clone()];
        if let Ok(c) = root.canonicalize()
            && c != root {
                v.push(c);
            }
        v
    }

    /// Is `p` inside the library folder?
    pub fn is_inside(&self, p: &Path) -> bool {
        relative_to(&self.roots(), p).is_some()
    }

    pub fn file_stats(&self) -> FileStats {
        let roots = self.roots();
        let mut s = FileStats::default();
        for e in &self.entries {
            match &e.file {
                None => s.without_pdf += 1,
                Some(f) if !f.exists() => s.missing.push(e.key.clone()),
                Some(f) if relative_to(&roots, f).is_some() => s.inside += 1,
                Some(_) => s.outside.push(e.key.clone()),
            }
        }
        s
    }

    /// Other copies of the library file in its folder that a sync service made
    /// on conflicting edits (iCloud: "Polyref Library 2.json").
    pub fn sync_conflicts(&self) -> Vec<PathBuf> {
        let Some(stem) = self.path.file_stem().map(|s| s.to_string_lossy().into_owned()) else { return vec![] };
        let Ok(dir) = std::fs::read_dir(self.root()) else { return vec![] };
        let mut v: Vec<PathBuf> = dir
            .flatten()
            .map(|d| d.path())
            .filter(|p| p != &self.path)
            .filter(|p| {
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                name.strip_prefix(&stem).and_then(|r| r.strip_suffix(".json")).is_some_and(|mid| {
                    let mid = mid.trim();
                    !mid.is_empty() && mid.chars().all(|c| c.is_ascii_digit())
                })
            })
            .collect();
        v.sort();
        v
    }

    /// Save this library as `<dir>/Polyref Library.json`; PDFs inside `dir`
    /// are then stored relative to it. With `copy_pdfs`, PDFs from outside
    /// are copied into `<dir>/PDFs/` first. The old file is left untouched and
    /// the device setting is not changed (see `set_configured_path`).
    pub fn move_to(&mut self, dir: &Path, copy_pdfs: bool) -> Result<MoveReport> {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let dir = dir.canonicalize()?;
        let target = dir.join(LIBRARY_FILE_NAME);
        if target.exists() {
            bail!("{} already exists; use it with `polyref library use`", target.display());
        }
        let mut moved = self.clone();
        moved.path = target.clone();
        let roots = moved.roots();
        let mut report = MoveReport { path: target, ..Default::default() };
        for e in &mut moved.entries {
            let Some(f) = e.file.clone() else { continue };
            if relative_to(&roots, &f).is_some() || !f.exists() {
                continue;
            }
            if copy_pdfs {
                let dest = unique_dest(&dir.join("PDFs"), &f)?;
                std::fs::copy(&f, &dest).with_context(|| format!("copying {}", f.display()))?;
                e.file = Some(dest);
                report.copied += 1;
            } else {
                report.outside.push(e.key.clone());
            }
        }
        moved.save()?;
        *self = moved;
        Ok(report)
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

fn relative_to(roots: &[PathBuf], p: &Path) -> Option<PathBuf> {
    let canon = p.canonicalize().ok();
    roots.iter().find_map(|r| {
        p.strip_prefix(r)
            .ok()
            .or_else(|| canon.as_deref().and_then(|c| c.strip_prefix(r).ok()))
            .filter(|rel| !rel.as_os_str().is_empty())
            .map(Path::to_path_buf)
    })
}

/// `dir/<name>`, or `dir/<stem> (2).<ext>`... if taken.
fn unique_dest(dir: &Path, src: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let name = src.file_name().context("PDF path has no file name")?;
    let mut dest = dir.join(name);
    let stem = src.file_stem().unwrap_or(name).to_string_lossy().into_owned();
    let ext = src.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let mut n = 2;
    while dest.exists() {
        dest = dir.join(format!("{stem} ({n}){ext}"));
        n += 1;
    }
    Ok(dest)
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
    fn relative_pdf_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Artigos");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        let inside = root.join("sub/Geim 2007.pdf");
        let outside = dir.path().join("elsewhere.pdf");
        std::fs::write(&inside, b"%PDF").unwrap();
        std::fs::write(&outside, b"%PDF").unwrap();

        let path = root.join(LIBRARY_FILE_NAME);
        let mut lib = Library::open(&path).unwrap();
        let mut a = entry("a", "10.1/a");
        a.file = Some(inside.canonicalize().unwrap()); // as `attach` stores it
        let mut b = entry("b", "10.1/b");
        b.file = Some(outside.clone());
        lib.insert(a);
        lib.insert(b);
        lib.save().unwrap();

        // On disk: relative inside the folder, absolute outside.
        let raw: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["version"], 2);
        assert_eq!(raw["entries"][0]["file"], "sub/Geim 2007.pdf");
        assert_eq!(raw["entries"][1]["file"], outside.to_str().unwrap());

        // In memory after reopening: absolute again; the folder can move (sync).
        let moved = dir.path().join("Other device");
        std::fs::rename(&root, &moved).unwrap();
        let lib = Library::open(&moved.join(LIBRARY_FILE_NAME)).unwrap();
        let f = lib.get("a").unwrap().file.clone().unwrap();
        assert_eq!(f, moved.join("sub/Geim 2007.pdf"));
        assert!(f.exists());
        let st = lib.file_stats();
        assert_eq!((st.inside, st.outside.as_slice()), (1, ["b".to_string()].as_slice()));
    }

    #[test]
    fn move_and_copy() {
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("paper.pdf");
        std::fs::write(&pdf, b"%PDF").unwrap();
        let mut lib = Library::open(&dir.path().join("old/library.json")).unwrap();
        let mut a = entry("a", "10.1/a");
        a.file = Some(pdf.clone());
        lib.insert(a);
        lib.save().unwrap();

        let target = dir.path().join("Synced");
        let mut kept = lib.clone();
        let r = kept.move_to(&target, false).unwrap();
        assert_eq!(r.outside, ["a"]);
        assert!(kept.move_to(&target, false).is_err(), "refuses to overwrite");

        let r = lib.move_to(&dir.path().join("Synced2"), true).unwrap();
        assert_eq!(r.copied, 1);
        assert_eq!(lib.file_stats().inside, 1);
        assert!(pdf.exists(), "original PDF stays");
        assert!(dir.path().join("old/library.json").exists(), "old library stays");
        let raw = std::fs::read_to_string(&r.path).unwrap();
        assert!(raw.contains("\"PDFs/paper.pdf\""));
    }

    #[test]
    fn conflict_copies() {
        let dir = tempfile::tempdir().unwrap();
        let mut lib = Library::open(&dir.path().join(LIBRARY_FILE_NAME)).unwrap();
        lib.save().unwrap();
        for n in ["Polyref Library 2.json", "Polyref Library 3.json", "Polyref Library notes.json", "other.json"] {
            std::fs::write(dir.path().join(n), "{}").unwrap();
        }
        let c: Vec<String> = lib.sync_conflicts().iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(c, ["Polyref Library 2.json", "Polyref Library 3.json"]);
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
