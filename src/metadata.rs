//! Converting metadata from online sources (CSL-JSON, Open Library, Google Books)
//! into library entries. Pure functions, no network.

use crate::entry::Entry;
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::LazyLock;

static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>").unwrap());
static WS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
static YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(1[5-9]\d\d|20\d\d)\b").unwrap());

/// Remove JATS/HTML markup and collapse whitespace.
pub fn clean_text(s: &str) -> String {
    let s = TAG.replace_all(s, "");
    let s = s
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    WS.replace_all(s.trim(), " ").into_owned()
}

/// A JSON value as a string: strings, numbers, or the first element of an array.
pub(crate) fn as_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(clean_text(s)).filter(|s| !s.is_empty()),
        Value::Number(n) => Some(n.to_string()),
        Value::Array(a) => a.iter().find_map(as_text),
        _ => None,
    }
}

fn new_entry(kind: &str, fields: BTreeMap<String, String>) -> Entry {
    let mut e = Entry {
        key: String::new(),
        kind: kind.into(),
        fields,
        tags: Default::default(),
        file: None,
        added: chrono::Local::now().format("%Y-%m-%d").to_string(),
    };
    e.key = e.suggested_key();
    e
}

/// "First Middle Last" → "Last, First Middle". Leaves "Last, First" alone.
pub fn flip_name(name: &str) -> String {
    let name = name.trim();
    if name.contains(',') {
        return name.to_string();
    }
    match name.rsplit_once(' ') {
        Some((given, family)) => format!("{family}, {given}"),
        None => name.to_string(),
    }
}

fn csl_names(v: Option<&Value>) -> Option<String> {
    let arr = v?.as_array()?;
    let names: Vec<String> = arr
        .iter()
        .filter_map(|p| {
            let family = p.get("family").and_then(as_text);
            let given = p.get("given").and_then(as_text);
            match (family, given) {
                (Some(f), Some(g)) => Some(format!("{f}, {g}")),
                (Some(f), None) => Some(format!("{{{f}}}")),
                _ => p
                    .get("literal")
                    .or_else(|| p.get("name"))
                    .and_then(as_text)
                    .map(|l| format!("{{{l}}}")), // corporate author: protect from splitting
            }
        })
        .collect();
    (!names.is_empty()).then(|| names.join(" and "))
}

/// Map CSL-JSON (what doi.org content negotiation returns for Crossref and
/// DataCite DOIs) to an entry.
pub fn from_csl(csl: &Value) -> Entry {
    let mut f = BTreeMap::new();
    let mut put = |k: &str, v: Option<String>| {
        if let Some(v) = v.filter(|v| !v.is_empty()) {
            f.insert(k.to_string(), v);
        }
    };
    let get = |k: &str| csl.get(k).and_then(as_text);

    let csl_type = csl.get("type").and_then(Value::as_str).unwrap_or("");
    let container = get("container-title");
    let doi = get("DOI");
    let is_arxiv = doi
        .as_deref()
        .is_some_and(|d| d.to_ascii_lowercase().starts_with("10.48550/arxiv."));

    let kind = match csl_type {
        "article-journal" | "journal-article" => "article",
        "paper-conference" | "proceedings-article" => "inproceedings",
        "chapter" | "book-chapter" => "incollection",
        "book" | "monograph" | "edited-book" => "book",
        "report" => "techreport",
        "thesis" | "dissertation" => "phdthesis",
        "article" if container.is_some() && !is_arxiv => "article",
        _ => "misc",
    };

    put("author", csl_names(csl.get("author")));
    put("editor", csl_names(csl.get("editor")));
    let title = get("title");
    let subtitle = get("subtitle");
    put(
        "title",
        match (title, subtitle) {
            (Some(t), Some(s)) if !t.contains(&s) => Some(format!("{t}: {s}")),
            (t, _) => t,
        },
    );
    match kind {
        "article" => put("journal", container),
        "inproceedings" | "incollection" => put("booktitle", container),
        "book" => put("series", get("collection-title")),
        _ => {}
    }

    if let Some(parts) = ["issued", "published-print", "published-online", "created"]
        .iter()
        .find_map(|k| csl.pointer(&format!("/{k}/date-parts/0")).and_then(Value::as_array))
    {
        put("year", parts.first().and_then(as_text));
        put("month", parts.get(1).and_then(as_text));
    }

    put("volume", get("volume"));
    put("number", get("issue").or_else(|| get("number")));
    put("pages", get("page").or_else(|| get("article-number")).map(|p| p.replace(['-', '–'], "--").replace("----", "--")));
    if kind == "misc" && is_arxiv {
        put("howpublished", Some("arXiv preprint".into()));
    }
    let publisher = get("publisher");
    match kind {
        "techreport" => put("institution", publisher),
        "phdthesis" => put("school", publisher),
        _ if kind == "article" || is_arxiv => {}
        _ => put("publisher", publisher),
    }
    if kind != "article" {
        put("address", get("publisher-place"));
    }
    put("edition", get("edition"));
    put("isbn", get("ISBN"));
    if kind == "article" {
        put("issn", get("ISSN"));
    }
    if is_arxiv {
        let id = doi.as_deref().unwrap_or("")[15..].to_string(); // after "10.48550/arxiv."
        put("eprint", Some(id));
        put("archiveprefix", Some("arXiv".into()));
    }
    // Skip the URL when it is just the DOI resolver link.
    let url = get("URL").filter(|u| !u.contains("doi.org/"));
    put("url", url);
    put("doi", doi);

    new_entry(kind, f)
}

/// Open Library `api/books?jscmd=data` record for a single ISBN.
pub fn from_openlibrary(rec: &Value, isbn: &str) -> Entry {
    let mut f = BTreeMap::new();
    let names = |k: &str| -> Option<Vec<String>> {
        let v: Vec<String> = rec
            .get(k)?
            .as_array()?
            .iter()
            .filter_map(|a| a.get("name").and_then(as_text))
            .collect();
        (!v.is_empty()).then_some(v)
    };

    if let Some(a) = names("authors") {
        f.insert("author".into(), a.iter().map(|n| flip_name(n)).collect::<Vec<_>>().join(" and "));
    }
    let title = rec.get("title").and_then(as_text);
    let subtitle = rec.get("subtitle").and_then(as_text);
    if let Some(t) = title {
        f.insert(
            "title".into(),
            match subtitle {
                Some(s) => format!("{t}: {s}"),
                None => t,
            },
        );
    }
    if let Some(p) = names("publishers") {
        f.insert("publisher".into(), p[0].clone());
    }
    if let Some(p) = names("publish_places") {
        f.insert("address".into(), p[0].clone());
    }
    if let Some(y) = rec
        .get("publish_date")
        .and_then(as_text)
        .and_then(|d| YEAR.find(&d).map(|m| m.as_str().to_string()))
    {
        f.insert("year".into(), y);
    }
    f.insert("isbn".into(), isbn.into());
    new_entry("book", f)
}

/// Google Books `volumes?q=isbn:` → first item's `volumeInfo`.
pub fn from_google_books(info: &Value, isbn: &str) -> Entry {
    let mut f = BTreeMap::new();
    if let Some(a) = info.get("authors").and_then(Value::as_array) {
        let a: Vec<String> = a.iter().filter_map(as_text).map(|n| flip_name(&n)).collect();
        if !a.is_empty() {
            f.insert("author".into(), a.join(" and "));
        }
    }
    let title = info.get("title").and_then(as_text);
    let subtitle = info.get("subtitle").and_then(as_text);
    if let Some(t) = title {
        f.insert(
            "title".into(),
            match subtitle {
                Some(s) => format!("{t}: {s}"),
                None => t,
            },
        );
    }
    if let Some(p) = info.get("publisher").and_then(as_text) {
        f.insert("publisher".into(), p);
    }
    if let Some(y) = info
        .get("publishedDate")
        .and_then(as_text)
        .and_then(|d| YEAR.find(&d).map(|m| m.as_str().to_string()))
    {
        f.insert("year".into(), y);
    }
    f.insert("isbn".into(), isbn.into());
    new_entry("book", f)
}

pub(crate) fn words(s: &str) -> Vec<String> {
    deunicode::deunicode(&clean_text(s))
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Is a Crossref search result (`/works` item) really the work described by
/// `query` (a PDF title or a citation-style file name)? Deliberately strict:
/// a wrong match silently corrupts the library, a miss just asks the user for a DOI.
pub fn search_hit_matches(query: &str, item: &Value) -> bool {
    let q = words(query);
    let has = |w: &str| q.iter().any(|x| x == w);

    // Year: when the query names years, the item's must be one of them (±1 for
    // online-first vs. print).
    let query_years: Vec<i64> = q
        .iter()
        .filter(|w| w.len() == 4)
        .filter_map(|w| w.parse().ok())
        .filter(|y| (1500..2100).contains(y))
        .collect();
    let item_year = ["issued", "published-print", "published-online"]
        .iter()
        .find_map(|k| item.pointer(&format!("/{k}/date-parts/0/0")).and_then(Value::as_i64));
    if let (false, Some(y)) = (query_years.is_empty(), item_year)
        && !query_years.iter().any(|qy| (qy - y).abs() <= 1) {
            return false;
        }

    // Citation match: volume and first page/article number both in the query.
    let text = |k: &str| item.get(k).and_then(as_text).map(|s| s.to_lowercase());
    let first_page = text("page")
        .map(|p| p.split(['-', '–']).next().unwrap_or("").to_string())
        .or_else(|| text("article-number"));
    if let (Some(vol), Some(page)) = (text("volume"), first_page) {
        let page_ok = !page.is_empty() && (has(&page) || has(page.trim_start_matches('0')));
        if has(&vol) && page_ok {
            let author_ok = item
                .pointer("/author/0/family")
                .and_then(as_text)
                .map(|f| words(&f).iter().all(|w| has(w)))
                .unwrap_or(true);
            if author_ok {
                return true;
            }
        }
    }

    // Title match: nearly all significant title words present in the query.
    let title_words: Vec<String> = item
        .get("title")
        .and_then(as_text)
        .map(|t| words(&t).into_iter().filter(|w| w.len() > 3).collect())
        .unwrap_or_default();
    if title_words.len() >= 3 {
        let hits = title_words.iter().filter(|w| has(w)).count();
        return hits * 10 >= title_words.len() * 9;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn crossref_article() {
        let csl = json!({
            "type": "article-journal",
            "title": "Observation of <i>Gravitational</i> Waves from a Binary Black Hole Merger",
            "container-title": "Physical Review Letters",
            "author": [
                {"family": "Abbott", "given": "B. P."},
                {"literal": "LIGO Scientific Collaboration"}
            ],
            "issued": {"date-parts": [[2016, 2]]},
            "volume": "116", "issue": "6", "page": "061102",
            "publisher": "American Physical Society",
            "DOI": "10.1103/PhysRevLett.116.061102",
            "URL": "http://dx.doi.org/10.1103/PhysRevLett.116.061102",
            "ISSN": ["0031-9007", "1079-7114"]
        });
        let e = from_csl(&csl);
        assert_eq!(e.kind, "article");
        assert_eq!(e.key, "abbott2016observation");
        assert_eq!(e.get("author"), Some("Abbott, B. P. and {LIGO Scientific Collaboration}"));
        assert_eq!(e.get("title"), Some("Observation of Gravitational Waves from a Binary Black Hole Merger"));
        assert_eq!(e.get("journal"), Some("Physical Review Letters"));
        assert_eq!(e.get("year"), Some("2016"));
        assert_eq!(e.get("month"), Some("2"));
        assert_eq!(e.get("number"), Some("6"));
        assert_eq!(e.get("issn"), Some("0031-9007"));
        assert_eq!(e.get("url"), None);
        assert_eq!(e.get("publisher"), None);
    }

    #[test]
    fn arxiv_datacite() {
        let csl = json!({
            "type": "article",
            "title": "Attention Is All You Need",
            "author": [{"family": "Vaswani", "given": "Ashish"}],
            "issued": {"date-parts": [[2017]]},
            "publisher": "arXiv",
            "DOI": "10.48550/ARXIV.1706.03762"
        });
        let e = from_csl(&csl);
        assert_eq!(e.kind, "misc");
        assert_eq!(e.get("eprint"), Some("1706.03762"));
        assert_eq!(e.get("archiveprefix"), Some("arXiv"));
        assert_eq!(e.key, "vaswani2017attention");
    }

    #[test]
    fn search_verification() {
        let item = json!({
            "DOI": "10.1103/RevModPhys.72.895",
            "title": ["The statistical theory of quantum dots"],
            "author": [{"family": "Alhassid", "given": "Y."}],
            "volume": "72", "issue": "4", "page": "895-968",
            "issued": {"date-parts": [[2000, 10]]}
        });
        assert!(search_hit_matches("Alhassid, Rev. Mod. Phys. 72, 895 (2000)", &item));
        assert!(search_hit_matches("The Statistical Theory of Quantum Dots", &item));
        assert!(!search_hit_matches("Alhassid, Rev. Mod. Phys. 72, 895 (2010)", &item), "wrong year");
        assert!(!search_hit_matches("Smith, Rev. Mod. Phys. 72, 895 (2000)", &item), "wrong author");
        assert!(!search_hit_matches("Alhassid, Rev. Mod. Phys. 73, 1 (2000)", &item), "wrong citation");
        assert!(!search_hit_matches("Quantum dots review", &item), "too vague");

        let prl = json!({
            "title": ["Observation of Gravitational Waves"],
            "author": [{"family": "Abbott"}],
            "volume": "116", "article-number": "061102",
            "issued": {"date-parts": [[2016]]}
        });
        assert!(search_hit_matches("Abbott et al., Phys. Rev. Lett. 116, 061102 (2016)", &prl));
    }

    #[test]
    fn page_ranges() {
        let e = from_csl(&json!({"type": "article-journal", "page": "100-110"}));
        assert_eq!(e.get("pages"), Some("100--110"));
    }

    #[test]
    fn openlibrary_book() {
        let rec = json!({
            "title": "Solid State Physics",
            "authors": [{"name": "Neil W. Ashcroft"}, {"name": "N. David Mermin"}],
            "publishers": [{"name": "Holt, Rinehart and Winston"}],
            "publish_places": [{"name": "New York"}],
            "publish_date": "1976"
        });
        let e = from_openlibrary(&rec, "9780030839931");
        assert_eq!(e.kind, "book");
        assert_eq!(e.get("author"), Some("Ashcroft, Neil W. and Mermin, N. David"));
        assert_eq!(e.key, "ashcroft1976solid");
        assert_eq!(e.get("isbn"), Some("9780030839931"));
    }
}
