//! Recognising what the user handed us: a DOI, an ISBN, an arXiv id or a PDF.

use anyhow::{Result, bail};
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Identifier {
    Doi(String),
    /// Always normalised to ISBN-13 digits.
    Isbn(String),
    /// Version suffix stripped (e.g. `2101.00001`).
    Arxiv(String),
    Pdf(PathBuf),
}

impl std::fmt::Display for Identifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Identifier::Doi(d) => write!(f, "DOI {d}"),
            Identifier::Isbn(i) => write!(f, "ISBN {i}"),
            Identifier::Arxiv(a) => write!(f, "arXiv:{a}"),
            Identifier::Pdf(p) => write!(f, "PDF {}", p.display()),
        }
    }
}

static DOI_EXACT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^10\.\d{4,9}/\S+$").unwrap());
static DOI_IN_TEXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(10\.\d{4,9}/[-._;()/:<>A-Za-z0-9]+)").unwrap());
static ARXIV_NEW: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d{4}\.\d{4,5})(v\d+)?$").unwrap());
static ARXIV_OLD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([a-z\-]+(?:\.[A-Z]{2})?/\d{7})(v\d+)?$").unwrap());
static ARXIV_IN_TEXT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)arXiv:\s*(\d{4}\.\d{4,5}|[a-z\-]+(?:\.[A-Z]{2})?/\d{7})(v\d+)?").unwrap()
});

/// Classify a single command-line input.
pub fn detect(input: &str) -> Result<Identifier> {
    let s = input.trim();

    let path = Path::new(s);
    if path.is_file() {
        let is_pdf = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
        if is_pdf {
            return Ok(Identifier::Pdf(path.to_path_buf()));
        }
        bail!("{s} is a file but not a PDF");
    }

    let lower = s.to_ascii_lowercase();

    // DOI, with or without resolver prefix.
    for prefix in [
        "https://doi.org/",
        "http://doi.org/",
        "https://dx.doi.org/",
        "http://dx.doi.org/",
        "doi.org/",
        "doi:",
    ] {
        if lower.starts_with(prefix) {
            return Ok(Identifier::Doi(clean_doi(s[prefix.len()..].trim())));
        }
    }
    if DOI_EXACT.is_match(s) {
        return Ok(Identifier::Doi(clean_doi(s)));
    }

    // arXiv.
    let mut ax = s;
    for prefix in [
        "https://arxiv.org/abs/",
        "http://arxiv.org/abs/",
        "https://arxiv.org/pdf/",
        "http://arxiv.org/pdf/",
        "arxiv.org/abs/",
        "arxiv:",
    ] {
        if lower.starts_with(prefix) {
            ax = s[prefix.len()..].trim_end_matches(".pdf");
            break;
        }
    }
    if let Some(c) = ARXIV_NEW.captures(ax).or_else(|| ARXIV_OLD.captures(ax)) {
        return Ok(Identifier::Arxiv(c[1].to_string()));
    }

    // ISBN.
    let isbn_raw = lower.strip_prefix("isbn:").unwrap_or(&lower).trim();
    if let Some(isbn) = normalize_isbn(isbn_raw) {
        return Ok(Identifier::Isbn(isbn));
    }

    bail!("could not recognise {s:?} as a DOI, ISBN, arXiv id or PDF path")
}

/// Strip trailing punctuation that regexes over prose tend to swallow.
pub fn clean_doi(doi: &str) -> String {
    let mut d = doi.trim().trim_end_matches(['.', ',', ';', ':']).to_string();
    // Drop an unbalanced closing parenthesis, e.g. "(see 10.1000/xyz)".
    while d.ends_with(')') && d.matches('(').count() < d.matches(')').count() {
        d.pop();
    }
    d
}

/// Accept ISBN-10 or ISBN-13 with hyphens/spaces; return ISBN-13 digits if the checksum holds.
pub fn normalize_isbn(raw: &str) -> Option<String> {
    let s: String = raw
        .chars()
        .filter(|c| !matches!(c, '-' | ' '))
        .collect::<String>()
        .to_ascii_uppercase();
    match s.len() {
        10 => {
            let ok_chars = s[..9].chars().all(|c| c.is_ascii_digit())
                && s.chars().last().is_some_and(|c| c.is_ascii_digit() || c == 'X');
            if !ok_chars {
                return None;
            }
            let sum: u32 = s
                .chars()
                .enumerate()
                .map(|(i, c)| {
                    let v = if c == 'X' { 10 } else { c.to_digit(10).unwrap() };
                    v * (10 - i as u32)
                })
                .sum();
            if !sum.is_multiple_of(11) {
                return None;
            }
            let body = format!("978{}", &s[..9]);
            Some(format!("{body}{}", isbn13_check(&body)))
        }
        13 => {
            if !s.chars().all(|c| c.is_ascii_digit()) || !(s.starts_with("978") || s.starts_with("979")) {
                return None;
            }
            (isbn13_check(&s[..12]) == s[12..].chars().next()?.to_digit(10)?).then_some(s)
        }
        _ => None,
    }
}

fn isbn13_check(first12: &str) -> u32 {
    let sum: u32 = first12
        .chars()
        .enumerate()
        .map(|(i, c)| c.to_digit(10).unwrap() * if i % 2 == 0 { 1 } else { 3 })
        .sum();
    (10 - sum % 10) % 10
}

/// First DOI found in free text (e.g. the first pages of a PDF).
pub fn find_doi(text: &str) -> Option<String> {
    DOI_IN_TEXT
        .captures(text)
        .map(|c| clean_doi(&c[1]))
}

/// First arXiv id found in free text.
pub fn find_arxiv(text: &str) -> Option<String> {
    ARXIV_IN_TEXT.captures(text).map(|c| c[1].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dois() {
        assert_eq!(
            detect("10.1103/PhysRevLett.116.061102").unwrap(),
            Identifier::Doi("10.1103/PhysRevLett.116.061102".into())
        );
        assert_eq!(
            detect("https://doi.org/10.1038/nature14539").unwrap(),
            Identifier::Doi("10.1038/nature14539".into())
        );
        assert_eq!(
            detect("doi:10.1038/nature14539.").unwrap(),
            Identifier::Doi("10.1038/nature14539".into())
        );
    }

    #[test]
    fn arxiv_ids() {
        assert_eq!(detect("2101.00001v2").unwrap(), Identifier::Arxiv("2101.00001".into()));
        assert_eq!(
            detect("https://arxiv.org/abs/1706.03762").unwrap(),
            Identifier::Arxiv("1706.03762".into())
        );
        assert_eq!(
            detect("arXiv:cond-mat/0410550").unwrap(),
            Identifier::Arxiv("cond-mat/0410550".into())
        );
    }

    #[test]
    fn isbns() {
        // ISBN-10 → ISBN-13
        assert_eq!(normalize_isbn("0-306-40615-2").as_deref(), Some("9780306406157"));
        assert_eq!(normalize_isbn("978-0-306-40615-7").as_deref(), Some("9780306406157"));
        assert_eq!(normalize_isbn("978-0-306-40615-8"), None);
        assert_eq!(detect("ISBN: 0-8044-2957-X").unwrap(), Identifier::Isbn("9780804429573".into()));
    }

    #[test]
    fn text_search() {
        let t = "Phys. Rev. B 99, 1 (2019). DOI: 10.1103/PhysRevB.99.155125. Received...";
        assert_eq!(find_doi(t).as_deref(), Some("10.1103/PhysRevB.99.155125"));
        assert_eq!(find_doi("(see 10.1000/xyz123)").as_deref(), Some("10.1000/xyz123"));
        assert_eq!(find_arxiv("arXiv:1706.03762v5 [cs.CL]").as_deref(), Some("1706.03762"));
    }

    #[test]
    fn garbage() {
        assert!(detect("hello world").is_err());
    }
}
