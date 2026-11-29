//! A library entry and its BibTeX rendering.

use deunicode::deunicode;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    /// BibTeX citation key, unique in the library.
    pub key: String,
    /// BibTeX entry type without `@` (article, book, inproceedings, ...).
    pub kind: String,
    /// Field values, stored as plain (unescaped) text. Names in `author`/`editor`
    /// use BibTeX's "Last, First and Last, First" convention.
    pub fields: BTreeMap<String, String>,
    #[serde(default)]
    pub tags: BTreeSet<String>,
    /// Local PDF attached to this entry, if any.
    #[serde(default)]
    pub file: Option<PathBuf>,
    /// ISO date the entry was added.
    pub added: String,
}

/// Fields printed first, in this order; everything else follows alphabetically.
const FIELD_ORDER: &[&str] = &[
    "author", "editor", "title", "subtitle", "journal", "booktitle", "series", "edition",
    "volume", "number", "pages", "year", "month", "publisher", "school", "institution",
    "address", "isbn", "issn", "doi", "eprint", "archiveprefix", "primaryclass", "url",
];

/// Fields whose content must not be TeX-escaped.
const VERBATIM: &[&str] = &["doi", "url", "eprint", "file"];

const STOPWORDS: &[&str] = &[
    "a", "an", "the", "on", "of", "in", "for", "to", "and", "at", "by", "with", "from", "is",
    "are", "via", "towards", "toward", "into",
];

impl Entry {
    pub fn get(&self, f: &str) -> Option<&str> {
        self.fields.get(f).map(String::as_str)
    }


    /// Family name of the first author (or editor), as written.
    pub fn first_author_family(&self) -> Option<&str> {
        let names = self.get("author").or_else(|| self.get("editor"))?;
        let first = names.split(" and ").next()?.trim();
        Some(match first.split_once(',') {
            Some((family, _)) => family.trim(),
            None => first.rsplit(' ').next().unwrap_or(first),
        })
    }

    /// `familyYEARword`, ASCII-folded and lowercase, e.g. `einstein1905elektrodynamik`.
    pub fn suggested_key(&self) -> String {
        let simplify = |s: &str| -> String {
            deunicode(s)
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .collect::<String>()
                .to_ascii_lowercase()
        };
        let author = self
            .first_author_family()
            .map(simplify)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "anon".into());
        let year = self.get("year").map(simplify).unwrap_or_default();
        let word = self
            .get("title")
            .and_then(|t| {
                t.split(|c: char| c.is_whitespace() || c == '-')
                    .map(simplify)
                    .find(|w| w.len() > 1 && !STOPWORDS.contains(&w.as_str()))
            })
            .unwrap_or_default();
        format!("{author}{year}{word}")
    }

    /// Short one-line description for listings.
    pub fn summary(&self) -> String {
        let author = self.first_author_family().unwrap_or("?");
        let more = self
            .get("author")
            .is_some_and(|a| a.contains(" and "));
        let year = self.get("year").unwrap_or("????");
        let title = self.get("title").unwrap_or("(untitled)");
        format!(
            "{author}{} ({year}) {title}",
            if more { " et al." } else { "" }
        )
    }

    /// Render as a BibTeX entry.
    pub fn to_bibtex(&self) -> String {
        let mut fields: Vec<(&str, String)> = Vec::new();
        for f in FIELD_ORDER {
            if let Some(v) = self.fields.get(*f) {
                fields.push((f, v.clone()));
            }
        }
        for (f, v) in &self.fields {
            if !FIELD_ORDER.contains(&f.as_str()) {
                fields.push((f, v.clone()));
            }
        }
        if !self.tags.is_empty() && !self.fields.contains_key("keywords") {
            fields.push(("keywords", self.tags.iter().cloned().collect::<Vec<_>>().join(", ")));
        }
        if let Some(p) = &self.file {
            fields.push(("file", p.display().to_string()));
        }

        let width = fields.iter().map(|(f, _)| f.len()).max().unwrap_or(0);
        let mut out = format!("@{}{{{},\n", self.kind, self.key);
        for (f, v) in fields {
            let value = if VERBATIM.contains(&f) { v } else { escape_tex(&v) };
            let _ = writeln!(out, "  {f:<width$} = {{{value}}},");
        }
        out.push_str("}\n");
        out
    }
}

/// Escape characters that are special in TeX, and drop braces that would
/// leave the value unbalanced.
pub fn escape_tex(s: &str) -> String {
    // Titles from arXiv and some publishers already contain TeX math ("Bi$_2$Se$_3$").
    // If the dollars pair up, leave math spans and existing escapes untouched.
    let math_ok = s.matches('$').count().is_multiple_of(2);
    let mut in_math = false;
    let mut prev = '\0';
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let escaped = prev == '\\';
        prev = c;
        if escaped || in_math && c != '$' {
            out.push(c);
            continue;
        }
        match c {
            '$' if math_ok => {
                in_math = !in_math;
                out.push(c);
            }
            '&' | '%' | '$' | '#' | '_' => {
                out.push('\\');
                out.push(c);
            }
            '~' => out.push_str("\\textasciitilde{}"),
            '^' => out.push_str("\\textasciicircum{}"),
            _ => out.push(c),
        }
    }
    balance_braces(&out)
}

fn balance_braces(s: &str) -> String {
    let mut depth = 0i32;
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '{' => {
                depth += 1;
                out.push(c);
            }
            '}' if depth == 0 => {} // stray closer: drop
            '}' => {
                depth -= 1;
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    for _ in 0..depth {
        out.push('}');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Entry {
        let mut fields = BTreeMap::new();
        fields.insert("author".into(), "Müller, Jörg and Smith, Anna".into());
        fields.insert("title".into(), "The Quantum Hall effect in 50% of samples".into());
        fields.insert("year".into(), "2021".into());
        fields.insert("journal".into(), "Phys. Rev. B".into());
        fields.insert("doi".into(), "10.1103/PhysRevB.1_2".into());
        Entry {
            key: "x".into(),
            kind: "article".into(),
            fields,
            tags: ["stm".to_string()].into(),
            file: None,
            added: "2026-11-29".into(),
        }
    }

    #[test]
    fn key_generation() {
        assert_eq!(sample().suggested_key(), "muller2021quantum");
    }

    #[test]
    fn bibtex_output() {
        let b = sample().to_bibtex();
        assert!(b.starts_with("@article{x,\n"));
        assert!(b.contains("{The Quantum Hall effect in 50\\% of samples}"));
        assert!(b.contains("{10.1103/PhysRevB.1_2}"), "DOI must not be escaped");
        assert!(b.contains("keywords = {stm}"));
        // author before title before journal before year
        let pos = |s: &str| b.find(s).unwrap();
        assert!(pos("author") < pos("title") && pos("title") < pos("journal") && pos("journal") < pos("year"));
    }

    #[test]
    fn tex_passthrough() {
        assert_eq!(escape_tex("Bi$_2$Se$_3$ & co"), "Bi$_2$Se$_3$ \\& co");
        assert_eq!(escape_tex("already \\& escaped"), "already \\& escaped");
        assert_eq!(escape_tex("costs $5"), "costs \\$5");
    }

    #[test]
    fn braces_balanced() {
        assert_eq!(escape_tex("a}b{c"), "ab{c}");
    }

    #[test]
    fn summary() {
        assert_eq!(sample().summary(), "Müller et al. (2021) The Quantum Hall effect in 50% of samples");
    }
}
