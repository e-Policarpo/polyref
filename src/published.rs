//! Finding the published version (journal or conference, ideally with a DOI)
//! of an arXiv preprint.
//!
//! Sources, most trusted first:
//! 1. the arXiv record itself (`<arxiv:doi>`, `<arxiv:journal_ref>`, filled in by the authors),
//! 2. DataCite's record for 10.48550/arXiv.<id> (`IsVersionOf` relations, mirrored from arXiv),
//! 3. OpenAlex, which merges preprints with their published versions,
//! 4. Semantic Scholar (single attempt: it rate-limits hard without an API key),
//! 5. a strict Crossref title + first-author search (catches papers whose authors
//!    never updated arXiv, e.g. most conference proceedings).
//!
//! DBLP would help for computer science but blocks automated clients.

use crate::entry::Entry;
use crate::fetch::Fetcher;
use crate::metadata::{as_text, clean_text, words};
use anyhow::{Result, bail};
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    Arxiv,
    DataCite,
    OpenAlex,
    SemanticScholar,
    Crossref,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Arxiv => "arXiv record",
            Source::DataCite => "DataCite",
            Source::OpenAlex => "OpenAlex",
            Source::SemanticScholar => "Semantic Scholar",
            Source::Crossref => "Crossref search",
        }
    }
    /// Author-supplied links (the arXiv record, and DataCite which mirrors it).
    fn author_supplied(self) -> bool {
        matches!(self, Source::Arxiv | Source::DataCite)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confidence {
    /// Stated by the authors on arXiv, or found independently by two sources.
    High,
    /// One aggregator only; title checked against the preprint.
    Medium,
}

#[derive(Debug, Clone)]
pub struct Publication {
    /// Lowercase DOI, when the venue issues them (NeurIPS, ICLR, ICML... do not).
    pub doi: Option<String>,
    pub venue: Option<String>,
    /// Landing page when there is no DOI.
    pub url: Option<String>,
    /// Title of the published version, when looked up.
    pub title: Option<String>,
    pub year: Option<String>,
    pub sources: BTreeSet<Source>,
    pub confidence: Confidence,
}

impl Publication {
    pub fn link(&self) -> Option<String> {
        self.doi.as_ref().map(|d| format!("https://doi.org/{d}")).or_else(|| self.url.clone())
    }
}

#[derive(Debug, Clone, Default)]
pub struct Report {
    pub arxiv_id: String,
    pub title: Option<String>,
    /// Family names, in order.
    pub authors: Vec<String>,
    /// Free-text journal reference from arXiv ("Chin. Phys. Lett. 36, 076801 (2019)").
    pub journal_ref: Option<String>,
    pub published: Option<Publication>,
    /// Other candidates that were found but not chosen.
    pub alternatives: Vec<Publication>,
    /// Sources that failed or were skipped.
    pub notes: Vec<String>,
}

/// Candidate before ranking.
#[derive(Debug, Clone, Default)]
struct Candidate {
    doi: Option<String>,
    venue: Option<String>,
    url: Option<String>,
    sources: BTreeSet<Source>,
}

fn is_preprint_doi(doi: &str) -> bool {
    let d = doi.to_ascii_lowercase();
    d.starts_with("10.48550/") // arXiv's own DataCite DOIs
}

fn norm_doi(s: &str) -> Option<String> {
    let s = s.trim();
    let s = s
        .strip_prefix("https://doi.org/")
        .or_else(|| s.strip_prefix("http://doi.org/"))
        .or_else(|| s.strip_prefix("http://dx.doi.org/"))
        .or_else(|| s.strip_prefix("doi:"))
        .unwrap_or(s);
    let d = crate::ident::clean_doi(s).to_ascii_lowercase();
    (d.starts_with("10.") && d.contains('/') && !is_preprint_doi(&d)).then_some(d)
}

/// Dice coefficient over significant title words (0..=1).
pub fn title_similarity(a: &str, b: &str) -> f64 {
    let set = |s: &str| -> BTreeSet<String> { words(s).into_iter().filter(|w| w.len() > 2).collect() };
    let (a, b) = (set(a), set(b));
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    2.0 * a.intersection(&b).count() as f64 / (a.len() + b.len()) as f64
}

// ---------------------------------------------------------------------------
// arXiv API (Atom XML, parsed with regexes: we need four fields)

static ENTRY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<entry>(.*?)</entry>").unwrap());
static TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<title[^>]*>(.*?)</title>").unwrap());
static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<name>(.*?)</name>").unwrap());
static ADOI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<arxiv:doi[^>]*>(.*?)</arxiv:doi>").unwrap());
static AREF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<arxiv:journal_ref[^>]*>(.*?)</arxiv:journal_ref>").unwrap());

pub(crate) struct ArxivRecord {
    pub title: String,
    pub authors: Vec<String>,
    pub doi: Option<String>,
    pub journal_ref: Option<String>,
}

pub(crate) fn parse_arxiv_atom(xml: &str) -> Option<ArxivRecord> {
    let e = &ENTRY.captures(xml)?[1];
    let title = clean_text(&TITLE.captures(e)?[1]);
    if title.is_empty() || title == "Error" {
        return None;
    }
    let authors = NAME
        .captures_iter(e)
        .map(|c| {
            let n = clean_text(&c[1]);
            n.rsplit(' ').next().unwrap_or(&n).to_string()
        })
        .collect();
    Some(ArxivRecord {
        title,
        authors,
        doi: ADOI.captures(e).and_then(|c| norm_doi(&clean_text(&c[1]))),
        journal_ref: AREF.captures(e).map(|c| clean_text(&c[1])).filter(|s| !s.is_empty()),
    })
}

/// arXiv asks API clients for one request every 3 seconds.
static ARXIV_LAST: Mutex<Option<Instant>> = Mutex::new(None);

fn arxiv_record(f: &Fetcher, id: &str) -> Result<Option<ArxivRecord>> {
    {
        let mut last = ARXIV_LAST.lock().unwrap();
        if let Some(t) = *last {
            let wait = Duration::from_secs(3).saturating_sub(t.elapsed());
            std::thread::sleep(wait);
        }
        *last = Some(Instant::now());
    }
    let xml = f.get_text("https://export.arxiv.org/api/query", &[("id_list", id)])?;
    Ok(parse_arxiv_atom(&xml))
}

// ---------------------------------------------------------------------------
// Aggregators

fn datacite(f: &Fetcher, id: &str) -> Result<Vec<Candidate>> {
    let Some(v) = f.get_json(&format!("https://api.datacite.org/dois/10.48550/arXiv.{id}"), &[])? else {
        return Ok(vec![]);
    };
    Ok(v.pointer("/data/attributes/relatedIdentifiers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|r| {
            r.get("relatedIdentifierType").and_then(Value::as_str) == Some("DOI")
                && matches!(
                    r.get("relationType").and_then(Value::as_str),
                    Some("IsVersionOf" | "IsPreviousVersionOf" | "IsPublishedIn")
                )
        })
        .filter_map(|r| norm_doi(r.get("relatedIdentifier")?.as_str()?))
        .map(|doi| Candidate { doi: Some(doi), sources: [Source::DataCite].into(), ..Default::default() })
        .collect())
}

fn openalex_candidates(v: &Value) -> Vec<Candidate> {
    let mut out = vec![];
    if let Some(doi) = v.get("doi").and_then(Value::as_str).and_then(norm_doi) {
        out.push(Candidate { doi: Some(doi), sources: [Source::OpenAlex].into(), ..Default::default() });
    }
    for loc in v.get("locations").and_then(Value::as_array).into_iter().flatten() {
        if loc.get("version").and_then(Value::as_str) != Some("publishedVersion") {
            continue;
        }
        let Some(venue) = loc.pointer("/source/display_name").and_then(as_text) else { continue };
        if venue.eq_ignore_ascii_case("arxiv") {
            continue;
        }
        let url = loc.get("landing_page_url").and_then(Value::as_str);
        let doi = url.and_then(norm_doi);
        out.push(Candidate {
            url: if doi.is_none() { url.map(str::to_string) } else { None },
            doi,
            venue: Some(venue),
            sources: [Source::OpenAlex].into(),
        });
    }
    out
}

fn openalex(f: &Fetcher, id: &str) -> Result<Vec<Candidate>> {
    Ok(f.get_json(&format!("https://api.openalex.org/works/doi:10.48550/arXiv.{id}"), &[])?
        .map(|v| openalex_candidates(&v))
        .unwrap_or_default())
}

fn semantic_scholar(f: &Fetcher, id: &str) -> Result<Vec<Candidate>> {
    let Some(v) = f.get_json_once(
        &format!("https://api.semanticscholar.org/graph/v1/paper/arXiv:{id}"),
        &[("fields", "externalIds,venue,publicationVenue,year")],
    )?
    else {
        return Ok(vec![]);
    };
    let doi = v.pointer("/externalIds/DOI").and_then(Value::as_str).and_then(norm_doi);
    let venue = v
        .pointer("/publicationVenue/name")
        .and_then(as_text)
        .or_else(|| v.get("venue").and_then(as_text))
        .filter(|s| !s.eq_ignore_ascii_case("arxiv.org") && !s.eq_ignore_ascii_case("arxiv"));
    Ok(match (doi, venue) {
        (None, None) => vec![],
        (doi, venue) => vec![Candidate { doi, venue, sources: [Source::SemanticScholar].into(), ..Default::default() }],
    })
}

/// Strict: same title (≥ 0.9 similarity) and same first-author family name.
fn crossref_hit(title: &str, first_author: Option<&str>, item: &Value) -> Option<Candidate> {
    let doi = norm_doi(item.get("DOI")?.as_str()?)?;
    if item.get("type").and_then(Value::as_str) == Some("posted-content") {
        return None; // another preprint server
    }
    let hit_title = item.get("title").and_then(as_text)?;
    if title_similarity(title, &hit_title) < 0.9 {
        return None;
    }
    if let Some(fa) = first_author {
        let want = words(fa);
        let ok = item.get("author").and_then(Value::as_array).into_iter().flatten().take(3).any(|a| {
            a.get("family").and_then(as_text).is_some_and(|fam| {
                let got = words(&fam);
                want.iter().all(|w| got.contains(w)) || got.iter().all(|w| want.contains(w))
            })
        });
        if !ok {
            return None;
        }
    }
    Some(Candidate {
        doi: Some(doi),
        venue: item.get("container-title").and_then(as_text),
        sources: [Source::Crossref].into(),
        ..Default::default()
    })
}

fn crossref(f: &Fetcher, title: &str, first_author: Option<&str>) -> Result<Vec<Candidate>> {
    let q = format!("{title} {}", first_author.unwrap_or(""));
    let Some(v) = f.get_json(
        "https://api.crossref.org/works",
        &[("query.bibliographic", q.trim()), ("rows", "5"), ("select", "DOI,title,type,container-title,author")],
    )?
    else {
        return Ok(vec![]);
    };
    Ok(v.pointer("/message/items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|it| crossref_hit(title, first_author, it))
        .collect())
}

// ---------------------------------------------------------------------------
// Merging and ranking

fn merge(cands: Vec<Candidate>) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = vec![];
    for c in cands {
        let same = out.iter_mut().find(|o| match (&o.doi, &c.doi) {
            (Some(a), Some(b)) => a == b,
            (None, None) => o.url.is_some() && o.url == c.url,
            _ => false,
        });
        match same {
            Some(o) => {
                o.sources.extend(c.sources);
                o.venue = o.venue.take().or(c.venue);
            }
            None => out.push(c),
        }
    }
    // Venue-only hints (no DOI, no URL) corroborate a candidate with the same
    // venue and are otherwise dropped once anything more concrete exists.
    let (hints, mut out): (Vec<_>, Vec<_>) =
        out.into_iter().partition(|c| c.doi.is_none() && c.url.is_none());
    for h in hints {
        let hv = h.venue.as_deref().unwrap_or("");
        if let Some(o) = out.iter_mut().find(|o| o.venue.as_deref().is_some_and(|v| venue_matches(v, hv))) {
            o.sources.extend(h.sources);
        } else if out.is_empty() {
            out.push(h);
        }
    }
    // With a DOI in hand, DOI-less landing pages are repository mirrors (PubMed,
    // institutional repositories), not separate publications.
    if out.iter().any(|c| c.doi.is_some()) {
        out.retain(|c| c.doi.is_some());
    }
    out
}

fn venue_matches(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    !a.is_empty() && !b.is_empty() && (a.contains(&b) || b.contains(&a) || title_similarity(&a, &b) >= 0.6)
}

fn score(c: &Candidate) -> (bool, bool, usize) {
    (c.sources.iter().any(|s| s.author_supplied()), c.doi.is_some(), c.sources.len())
}

/// Look up the published version of arXiv paper `id` (no version suffix).
pub fn find_published(f: &Fetcher, id: &str) -> Result<Report> {
    let mut r = Report { arxiv_id: id.to_string(), ..Default::default() };
    let mut cands = vec![];

    match arxiv_record(f, id) {
        Ok(Some(rec)) => {
            if let Some(doi) = &rec.doi {
                cands.push(Candidate { doi: Some(doi.clone()), sources: [Source::Arxiv].into(), ..Default::default() });
            }
            r.title = Some(rec.title);
            r.authors = rec.authors;
            r.journal_ref = rec.journal_ref;
        }
        Ok(None) => bail!("arXiv has no paper {id}"),
        Err(e) => r.notes.push(format!("arXiv API failed: {e:#}")),
    }

    let lookups: [(Source, Box<dyn Fn() -> Result<Vec<Candidate>>>); 3] = [
        (Source::DataCite, Box::new(|| datacite(f, id))),
        (Source::OpenAlex, Box::new(|| openalex(f, id))),
        (Source::SemanticScholar, Box::new(|| semantic_scholar(f, id))),
    ];
    for (src, run) in lookups {
        match run() {
            Ok(c) => cands.extend(c),
            Err(e) => r.notes.push(format!("{} skipped: {e:#}", src.label())),
        }
    }
    if let Some(title) = r.title.clone() {
        match crossref(f, &title, r.authors.first().map(String::as_str)) {
            Ok(c) => cands.extend(c),
            Err(e) => r.notes.push(format!("Crossref search failed: {e:#}")),
        }
    }

    let mut cands = merge(cands);
    cands.sort_by_key(|c| std::cmp::Reverse(score(c)));

    let mut pubs: Vec<Publication> = vec![];
    for c in cands {
        let trusted = c.sources.iter().any(|s| s.author_supplied());
        let mut p = Publication {
            confidence: if trusted || c.sources.len() >= 2 { Confidence::High } else { Confidence::Medium },
            doi: c.doi,
            venue: c.venue,
            url: c.url,
            title: None,
            year: None,
            sources: c.sources,
        };
        // Look up the DOI's own metadata (venue, title, year) for the first few.
        if let Some(doi) = p.doi.clone().filter(|_| pubs.len() < 3) {
            match f.doi(&doi) {
                Ok(e) => {
                    p.venue = e.get("journal").or(e.get("booktitle")).map(str::to_string).or(p.venue);
                    p.title = e.get("title").map(str::to_string);
                    p.year = e.get("year").map(str::to_string);
                }
                Err(e) => r.notes.push(format!("could not resolve {doi}: {e:#}")),
            }
        }
        // A single aggregator whose title does not resemble the preprint's is
        // more likely a mismatch than a retitled paper.
        if p.confidence == Confidence::Medium
            && let (Some(a), Some(b)) = (&r.title, &p.title)
            && title_similarity(a, b) < 0.6
        {
            r.notes.push(format!(
                "ignored {} from {}: title differs ({b:?})",
                p.doi.as_deref().unwrap_or("?"),
                p.sources.iter().map(|s| s.label()).collect::<Vec<_>>().join(", ")
            ));
            continue;
        }
        pubs.push(p);
    }
    let mut it = pubs.into_iter();
    r.published = it.next();
    r.alternatives = it.collect();
    Ok(r)
}

/// arXiv id of a library entry, if it is (only) an arXiv preprint.
pub fn arxiv_id_of(e: &Entry) -> Option<String> {
    if let Some(doi) = e.get("doi") {
        let d = doi.to_ascii_lowercase();
        return d.strip_prefix("10.48550/arxiv.").map(|id| doi[doi.len() - id.len()..].to_string());
    }
    let is_arxiv = e.get("archiveprefix").is_some_and(|a| a.eq_ignore_ascii_case("arxiv"));
    is_arxiv.then(|| e.get("eprint").map(str::to_string)).flatten()
}

/// The published entry, keeping the preprint's key, tags, PDF and date added,
/// and its arXiv id as eprint fields.
pub fn upgrade_entry(preprint: &Entry, published: Entry, arxiv_id: &str) -> Entry {
    let mut e = published;
    e.key = preprint.key.clone();
    e.tags = preprint.tags.clone();
    e.file = preprint.file.clone();
    e.added = preprint.added.clone();
    e.fields.insert("eprint".into(), arxiv_id.into());
    e.fields.insert("archiveprefix".into(), "arXiv".into());
    if let Some(pc) = preprint.get("primaryclass") {
        e.fields.insert("primaryclass".into(), pc.into());
    }
    e
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn atom_parsing() {
        let xml = r#"<feed><title>arXiv Query</title><entry><id>x</id>
            <title>Experimental realization of an
              intrinsic magnetic topological insulator</title>
            <author><name>Yan Gong</name></author><author><name>Jingwen Guo</name></author>
            <arxiv:doi xmlns:arxiv="http://arxiv.org/schemas/atom">10.1088/0256-307X/36/7/076801</arxiv:doi>
            <arxiv:journal_ref xmlns:arxiv="http://arxiv.org/schemas/atom">Chin. Phys. Lett. 36, 076801 (2019)</arxiv:journal_ref>
            </entry></feed>"#;
        let r = parse_arxiv_atom(xml).unwrap();
        assert_eq!(r.title, "Experimental realization of an intrinsic magnetic topological insulator");
        assert_eq!(r.authors, ["Gong", "Guo"]);
        assert_eq!(r.doi.as_deref(), Some("10.1088/0256-307x/36/7/076801"));
        assert_eq!(r.journal_ref.as_deref(), Some("Chin. Phys. Lett. 36, 076801 (2019)"));
        assert!(parse_arxiv_atom("<feed><title>q</title></feed>").is_none());
    }

    #[test]
    fn openalex_locations() {
        let v = json!({
            "doi": "https://doi.org/10.48550/arxiv.1706.03762",
            "locations": [
                {"version": "publishedVersion", "landing_page_url": "https://proceedings.neurips.cc/x.html",
                 "source": {"display_name": "neural information processing systems"}},
                {"version": "submittedVersion", "landing_page_url": "http://arxiv.org/abs/1706.03762",
                 "source": {"display_name": "arXiv"}},
                {"version": "submittedVersion", "landing_page_url": "https://doi.org/10.65215/junk", "source": null}
            ]
        });
        let c = openalex_candidates(&v);
        assert_eq!(c.len(), 1, "preprint DOI and non-published locations are dropped");
        assert_eq!(c[0].doi, None);
        assert_eq!(c[0].url.as_deref(), Some("https://proceedings.neurips.cc/x.html"));
    }

    #[test]
    fn crossref_strictness() {
        let title = "Deep Residual Learning for Image Recognition";
        let good = json!({"DOI": "10.1109/CVPR.2016.90", "type": "proceedings-article",
            "title": ["Deep Residual Learning for Image Recognition"], "author": [{"family": "He"}]});
        let survey = json!({"DOI": "10.3390/app12188972", "type": "journal-article",
            "title": ["Deep Residual Learning for Image Recognition: A Survey"], "author": [{"family": "Shafiq"}]});
        let preprint = json!({"DOI": "10.22541/x", "type": "posted-content",
            "title": [title], "author": [{"family": "He"}]});
        assert_eq!(crossref_hit(title, Some("He"), &good).unwrap().doi.as_deref(), Some("10.1109/cvpr.2016.90"));
        assert!(crossref_hit(title, Some("He"), &survey).is_none());
        assert!(crossref_hit(title, Some("He"), &preprint).is_none());
    }

    #[test]
    fn merging_and_ranking() {
        let c = |doi: &str, s: Source| Candidate { doi: Some(doi.into()), sources: [s].into(), ..Default::default() };
        let venue_only = Candidate { venue: Some("CVPR".into()), sources: [Source::SemanticScholar].into(), ..Default::default() };
        let mut m = merge(vec![c("10.1/a", Source::OpenAlex), c("10.1/b", Source::Crossref), venue_only, c("10.1/a", Source::Crossref)]);
        m.sort_by_key(|c| std::cmp::Reverse(score(c)));
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].doi.as_deref(), Some("10.1/a"));
        assert_eq!(m[0].sources.len(), 2);

        // A venue hint corroborates a matching landing page; mirrors go when a DOI exists.
        let page = Candidate { url: Some("https://proceedings.neurips.cc/x".into()),
            venue: Some("neural information processing systems".into()), sources: [Source::OpenAlex].into(), ..Default::default() };
        let hint = Candidate { venue: Some("Neural Information Processing Systems".into()), sources: [Source::SemanticScholar].into(), ..Default::default() };
        let m = merge(vec![page.clone(), hint]);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].sources.len(), 2);
        let m = merge(vec![page, c("10.1/a", Source::Arxiv)]);
        assert_eq!(m.len(), 1);
        assert!(m[0].doi.is_some());
    }

    #[test]
    fn preprint_dois_rejected() {
        assert_eq!(norm_doi("https://doi.org/10.48550/arXiv.1706.03762"), None);
        assert_eq!(norm_doi("10.1038/S41586-019-1840-9"), Some("10.1038/s41586-019-1840-9".into()));
    }
}
