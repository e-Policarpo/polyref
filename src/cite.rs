//! Citation formatting with CSL styles (via hayagriva).
//!
//! Style catalog, in the order shown to users:
//! - journals: well-known journals mapped to their official parent style (assets/journals.tsv)
//! - built-in: the ~80 styles hayagriva ships
//! - bundled: extra parent styles from the CSL repository (assets/styles/*.csl)
//! - user: any `.csl` file dropped into `<data dir>/polyref/styles/`
//!
//! Style ids: a CSL id suffix (`american-physics-society`), `journal:<Title>`, or
//! `user:<file stem>`.

use crate::entry::Entry;
use anyhow::{Context, Result, anyhow, bail};
use hayagriva::archive::{self, ArchivedStyle};
use hayagriva::citationberg::{
    FontStyle, FontVariant, FontWeight, IndependentStyle, Locale, Style, VerticalAlign,
};
use hayagriva::{BibliographyDriver, BibliographyRequest, CitationItem, CitationRequest, ElemChild, ElemChildren, Formatting};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::OnceLock;

include!(concat!(env!("OUT_DIR"), "/bundled_styles.rs"));
const JOURNALS_TSV: &str = include_str!("../assets/journals.tsv");
pub const DEFAULT_STYLE: &str = "american-physics-society";
const CSL_PREFIX: &str = "http://www.zotero.org/styles/";

// ---------------------------------------------------------------------------
// Catalog

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Group {
    Journal,
    BuiltIn,
    Bundled,
    User,
}

#[derive(Debug, Clone)]
pub struct StyleInfo {
    pub id: String,
    /// What users see: journal title or style title.
    pub name: String,
    /// For journals, the parent style's id.
    pub parent: Option<String>,
    pub group: Group,
}

pub fn user_styles_dir() -> PathBuf {
    crate::library::default_path()
        .parent()
        .map(|p| p.join("styles"))
        .unwrap_or_else(|| PathBuf::from("styles"))
}

fn csl_title(xml: &str) -> Option<String> {
    let start = xml.find("<title>")? + 7;
    let end = xml[start..].find("</title>")? + start;
    Some(xml[start..end].replace("&amp;", "&").trim().to_string())
}

/// All styles, journals first, then built-in, bundled and user styles.
pub fn catalog() -> Vec<StyleInfo> {
    let mut v = Vec::new();
    for line in JOURNALS_TSV.lines().filter(|l| !l.starts_with('#')) {
        if let Some((title, parent)) = line.split_once('\t') {
            v.push(StyleInfo {
                id: format!("journal:{title}"),
                name: title.to_string(),
                parent: Some(parent.to_string()),
                group: Group::Journal,
            });
        }
    }
    for s in ArchivedStyle::all() {
        v.push(StyleInfo {
            id: s
                .csl_id()
                .strip_prefix(CSL_PREFIX)
                .map(str::to_string)
                .unwrap_or_else(|| s.names()[0].to_string()),
            name: s.display_name().to_string(),
            parent: None,
            group: Group::BuiltIn,
        });
    }
    for (id, xml) in BUNDLED_STYLES {
        v.push(StyleInfo {
            id: id.to_string(),
            name: csl_title(xml).unwrap_or_else(|| id.to_string()),
            parent: None,
            group: Group::Bundled,
        });
    }
    if let Ok(rd) = std::fs::read_dir(user_styles_dir()) {
        let mut files: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
        files.sort();
        for p in files.into_iter().filter(|p| p.extension().is_some_and(|e| e == "csl")) {
            let stem = p.file_stem().unwrap().to_string_lossy().to_string();
            let name = std::fs::read_to_string(&p).ok().and_then(|x| csl_title(&x)).unwrap_or(stem.clone());
            v.push(StyleInfo { id: format!("user:{stem}"), name, parent: None, group: Group::User });
        }
    }
    v
}

/// Human-readable name for a style id (falls back to the id).
pub fn style_name(id: &str) -> String {
    catalog().into_iter().find(|s| s.id == id).map(|s| s.name).unwrap_or_else(|| id.to_string())
}

/// Load a style by id, following dependent styles to their independent parent.
pub fn load_style(id: &str) -> Result<IndependentStyle> {
    load_style_depth(id, 0)
}

fn load_style_depth(id: &str, depth: u8) -> Result<IndependentStyle> {
    if depth > 4 {
        bail!("style {id}: too many dependent-style hops");
    }
    let id = id.trim().trim_start_matches(CSL_PREFIX);
    if let Some(title) = id.strip_prefix("journal:") {
        let parent = JOURNALS_TSV
            .lines()
            .find_map(|l| l.split_once('\t').filter(|(t, _)| *t == title).map(|(_, p)| p))
            .with_context(|| format!("unknown journal {title:?}"))?;
        return load_style_depth(parent, depth + 1);
    }
    let xml: String = if let Some(stem) = id.strip_prefix("user:") {
        let p = user_styles_dir().join(format!("{stem}.csl"));
        std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?
    } else if let Some(s) = ArchivedStyle::by_id(&format!("{CSL_PREFIX}{id}")).or_else(|| ArchivedStyle::by_name(id)) {
        return match s.get() {
            Style::Independent(i) => Ok(i),
            Style::Dependent(d) => load_style_depth(&d.parent_link.href.to_string(), depth + 1),
        };
    } else if let Some((_, xml)) = BUNDLED_STYLES.iter().find(|(sid, _)| *sid == id) {
        xml.to_string()
    } else {
        bail!("unknown citation style {id:?} (see `polyref styles`)");
    };
    match Style::from_xml(&xml).map_err(|e| anyhow!("style {id}: {e}"))? {
        Style::Independent(i) => Ok(i),
        Style::Dependent(d) => load_style_depth(&d.parent_link.href.to_string(), depth + 1),
    }
}

fn locales() -> &'static [Locale] {
    static L: OnceLock<Vec<Locale>> = OnceLock::new();
    L.get_or_init(archive::locales)
}

// ---------------------------------------------------------------------------
// Rich text

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Run {
    pub text: String,
    pub italic: bool,
    pub bold: bool,
    pub superscript: bool,
    pub subscript: bool,
    pub small_caps: bool,
}

impl Run {
    fn same_format(&self, o: &Run) -> bool {
        (self.italic, self.bold, self.superscript, self.subscript, self.small_caps)
            == (o.italic, o.bold, o.superscript, o.subscript, o.small_caps)
    }
}

pub type Rich = Vec<Run>;

pub fn plain(r: &[Run]) -> String {
    r.iter().map(|x| x.text.as_str()).collect()
}

pub fn html(r: &[Run]) -> String {
    let mut s = String::new();
    for run in r {
        let mut t = run.text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        if run.small_caps {
            t = format!("<span style=\"font-variant:small-caps\">{t}</span>");
        }
        if run.superscript {
            t = format!("<sup>{t}</sup>");
        }
        if run.subscript {
            t = format!("<sub>{t}</sub>");
        }
        if run.bold {
            t = format!("<b>{t}</b>");
        }
        if run.italic {
            t = format!("<i>{t}</i>");
        }
        s.push_str(&t);
    }
    s
}

/// Replace superscript runs by Unicode superscript characters where possible
/// (for targets that cannot do superscript formatting, e.g. Pages scripting).
pub fn unicode_superscripts(r: &[Run]) -> Rich {
    let map = |c: char| -> Option<char> {
        Some(match c {
            '0' => '⁰', '1' => '¹', '2' => '²', '3' => '³', '4' => '⁴',
            '5' => '⁵', '6' => '⁶', '7' => '⁷', '8' => '⁸', '9' => '⁹',
            '-' | '–' | '−' => '⁻', '+' => '⁺', '(' => '⁽', ')' => '⁾', ',' => '˒',
            ' ' => ' ',
            _ => return None,
        })
    };
    r.iter()
        .map(|run| {
            if run.superscript
                && let Some(t) = run.text.chars().map(map).collect::<Option<String>>() {
                    return Run { text: t, superscript: false, ..run.clone() };
                }
            run.clone()
        })
        .collect()
}

fn push(out: &mut Rich, run: Run) {
    if run.text.is_empty() {
        return;
    }
    match out.last_mut() {
        Some(last) if last.same_format(&run) => last.text.push_str(&run.text),
        _ => out.push(run),
    }
}

fn run_from(text: &str, f: &Formatting) -> Run {
    Run {
        text: text.to_string(),
        italic: matches!(f.font_style, FontStyle::Italic),
        bold: matches!(f.font_weight, FontWeight::Bold),
        superscript: matches!(f.vertical_align, VerticalAlign::Sup),
        subscript: matches!(f.vertical_align, VerticalAlign::Sub),
        small_caps: matches!(f.font_variant, FontVariant::SmallCaps),
    }
}

fn walk_child(c: &ElemChild, out: &mut Rich) {
    match c {
        ElemChild::Text(t) => push(out, run_from(&t.text, &t.formatting)),
        ElemChild::Link { text, .. } => push(out, run_from(&text.text, &text.formatting)),
        ElemChild::Elem(e) => walk(&e.children, out),
        ElemChild::Markup(m) => push(out, Run { text: m.clone(), ..Default::default() }),
        ElemChild::Transparent { .. } => {}
    }
}

fn walk(children: &ElemChildren, out: &mut Rich) {
    for c in &children.0 {
        walk_child(c, out);
    }
}

// ---------------------------------------------------------------------------
// Formatting

pub struct Output {
    /// One rendered in-text citation per requested citation group.
    pub citations: Vec<Rich>,
    /// Bibliography entries in style order: (citation key, text).
    pub bibliography: Vec<(String, Rich)>,
    /// Citation keys not found in the library or not convertible.
    pub missing: Vec<String>,
}

/// Convert library entries to hayagriva entries (one at a time, so a single odd
/// entry can't break the whole document).
fn to_hayagriva<'a>(
    entries: impl IntoIterator<Item = &'a Entry>,
) -> (BTreeMap<String, hayagriva::Entry>, Vec<String>) {
    let mut map = BTreeMap::new();
    let mut bad = Vec::new();
    for e in entries {
        match hayagriva::io::from_biblatex_str(&e.to_bibtex()) {
            Ok(lib) => match lib.get(&e.key) {
                Some(h) => {
                    let mut h = h.clone();
                    // Article numbers like PRL's "061102" would lose their leading
                    // zero as a number; keep them verbatim.
                    if let Some(p) = e.get("pages").filter(|p| p.starts_with('0') && !p.contains('-')) {
                        let digits = p.trim_start_matches('0');
                        if let Ok(v) = digits.parse::<i32>() {
                            use hayagriva::types::{MaybeTyped, Numeric, PageRanges, PageRangesPart};
                            let mut n = Numeric::new(v);
                            n.prefix = Some(Box::new("0".repeat(p.len() - digits.len())));
                            h.set_page_range(MaybeTyped::Typed(PageRanges::new(vec![PageRangesPart::SinglePage(n)])));
                        }
                    }
                    map.insert(e.key.clone(), h);
                }
                None => bad.push(e.key.clone()),
            },
            Err(_) => bad.push(e.key.clone()),
        }
    }
    (map, bad)
}

/// Format citation groups (each a list of keys, in document order) and the
/// bibliography of everything cited.
pub fn format(
    lib: &crate::library::Library,
    style: &IndependentStyle,
    groups: &[Vec<String>],
) -> Result<Output> {
    let wanted: std::collections::BTreeSet<&str> = groups.iter().flatten().map(String::as_str).collect();
    let (entries, mut missing) = to_hayagriva(lib.entries.iter().filter(|e| wanted.contains(e.key.as_str())));
    for k in &wanted {
        if !entries.contains_key(*k) && !lib.entries.iter().any(|e| e.key == *k) {
            missing.push(k.to_string());
        }
    }
    missing.sort();
    missing.dedup();

    let mut driver = BibliographyDriver::new();
    let mut rendered_idx = Vec::new(); // which groups produced a citation
    for (i, g) in groups.iter().enumerate() {
        let items: Vec<CitationItem<hayagriva::Entry>> =
            g.iter().filter_map(|k| entries.get(k)).map(CitationItem::with_entry).collect();
        if items.is_empty() {
            continue;
        }
        driver.citation(CitationRequest::from_items(items, style, locales()));
        rendered_idx.push(i);
    }
    let rendered = driver.finish(BibliographyRequest::new(style, None, locales()));

    let mut citations = vec![Rich::new(); groups.len()];
    for (i, c) in rendered_idx.into_iter().zip(rendered.citations) {
        let mut r = Rich::new();
        walk(&c.citation, &mut r);
        citations[i] = r;
    }
    let bibliography = rendered
        .bibliography
        .map(|b| {
            b.items
                .into_iter()
                .map(|item| {
                    let mut r = Rich::new();
                    if let Some(first) = &item.first_field {
                        walk_child(first, &mut r);
                        push(&mut r, Run { text: " ".into(), ..Default::default() });
                    }
                    walk(&item.content, &mut r);
                    (item.key, r)
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Output { citations, bibliography, missing })
}

/// True when a citation's text depends on the other works cited in the document,
/// as in every numbered style ("[1]", "¹"): numbered by order of citation (APS,
/// Nature) or alphabetically (ACM). Such a citation is only right when the whole
/// document is formatted together; formatted on its own it always gets number 1.
/// Tested by citing each of two sample works alone and after the other, which also
/// covers user .csl files without a `citation-format` category. If the test cannot
/// run, the answer is false.
pub fn citations_need_whole_document(style: &IndependentStyle) -> bool {
    const SAMPLE: &str = "@article{pra, author={Alpha, Anna}, title={One}, journal={J. Test}, year={2001}}\n\
                          @article{prb, author={Beta, Bruno}, title={Two}, journal={J. Test}, year={2005}}";
    let Ok(bib) = hayagriva::io::from_biblatex_str(SAMPLE) else { return false };
    let (Some(a), Some(b)) = (bib.get("pra"), bib.get("prb")) else { return false };
    // Text of the last citation after citing `works` one by one.
    let last = |works: &[&hayagriva::Entry]| -> Option<String> {
        let mut driver = BibliographyDriver::new();
        for &e in works {
            driver.citation(CitationRequest::from_items(vec![CitationItem::with_entry(e)], style, locales()));
        }
        let out = driver.finish(BibliographyRequest::new(style, None, locales()));
        let mut r = Rich::new();
        walk(&out.citations.last()?.citation, &mut r);
        Some(plain(&r))
    };
    last(&[a]) != last(&[b, a]) || last(&[b]) != last(&[a, b])
}

/// Convenience: one citation for `keys` plus their bibliography entries.
pub fn cite_keys(lib: &crate::library::Library, style_id: &str, keys: &[String]) -> Result<Output> {
    let style = load_style(style_id)?;
    format(lib, &style, &[keys.to_vec()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Library;
    use std::collections::BTreeMap as Map;

    fn lib() -> Library {
        let mut lib = Library::default();
        let mut f = Map::new();
        for (k, v) in [
            ("author", "Abbott, B. P. and Smith, A."),
            ("title", "Observation of Gravitational Waves"),
            ("journal", "Physical Review Letters"),
            ("volume", "116"),
            ("pages", "061102"),
            ("year", "2016"),
        ] {
            f.insert(k.to_string(), v.to_string());
        }
        lib.insert(Entry { key: "abbott2016".into(), kind: "article".into(), fields: f, tags: Default::default(), file: None, added: "2026-11-30".into() });
        let mut f = Map::new();
        for (k, v) in [("author", "Ando, Yoichi"), ("title", "Topological Insulator Materials"), ("journal", "J. Phys. Soc. Jpn."), ("volume", "82"), ("pages", "102001"), ("year", "2013")] {
            f.insert(k.to_string(), v.to_string());
        }
        lib.insert(Entry { key: "ando2013".into(), kind: "article".into(), fields: f, tags: Default::default(), file: None, added: "2026-11-30".into() });
        lib
    }

    #[test]
    fn every_catalog_style_loads() {
        let cat = catalog();
        assert!(cat.iter().filter(|s| s.group == Group::Journal).count() > 100);
        for s in cat.iter().filter(|s| s.group != Group::User) {
            load_style(&s.id).unwrap_or_else(|e| panic!("{}: {e}", s.id));
        }
    }

    #[test]
    fn aps_numeric() {
        let style = load_style(DEFAULT_STYLE).unwrap();
        let out = format(&lib(), &style, &[vec!["ando2013".into()], vec!["abbott2016".into(), "ando2013".into()]]).unwrap();
        assert_eq!(plain(&out.citations[0]).trim_start_matches(['\u{a0}', ' ']), "[1]");
        assert_eq!(plain(&out.citations[1]).trim_start_matches(['\u{a0}', ' ']), "[1,2]");
        assert_eq!(out.bibliography.len(), 2);
        assert_eq!(out.bibliography[0].0, "ando2013");
        let first = &out.bibliography[0].1;
        assert!(plain(first).contains("Y. Ando"), "{}", plain(first));
        assert!(first.iter().any(|r| r.bold), "APS volume is bold");
        assert!(plain(&out.bibliography[1].1).contains("061102"), "leading zero kept: {}", plain(&out.bibliography[1].1));
        assert!(out.missing.is_empty());
    }

    #[test]
    fn author_date_and_missing() {
        let style = load_style("american-psychological-association").unwrap();
        let out = format(&lib(), &style, &[vec!["ando2013".into(), "nope".into()]]).unwrap();
        assert_eq!(plain(&out.citations[0]), "(Ando, 2013)");
        assert_eq!(out.missing, vec!["nope".to_string()]);
        assert!(out.bibliography[0].1.iter().any(|r| r.italic && r.text.contains("J. Phys. Soc. Jpn.")));
    }

    #[test]
    fn journal_alias_and_superscripts() {
        let style = load_style("journal:Nature Communications").unwrap();
        let out = format(&lib(), &style, &[vec!["abbott2016".into(), "ando2013".into()]]).unwrap();
        let c = unicode_superscripts(&out.citations[0]);
        assert_eq!(plain(&c), "¹˒²");
    }

    #[test]
    fn whole_document_styles() {
        // numbered by citation order, superscript, and alphabetically numbered (ACM)
        for id in ["american-physics-society", "journal:Nature Communications", "association-for-computing-machinery"] {
            assert!(citations_need_whole_document(&load_style(id).unwrap()), "{id} is numbered");
        }
        for id in ["apa", "chicago-author-date", "alphanumeric"] {
            assert!(!citations_need_whole_document(&load_style(id).unwrap()), "{id} stands alone");
        }
    }

    #[test]
    fn html_output() {
        let r = vec![Run { text: "Nature".into(), italic: true, ..Default::default() }, Run { text: " 1 & 2".into(), ..Default::default() }];
        assert_eq!(html(&r), "<i>Nature</i> 1 &amp; 2");
    }
}
