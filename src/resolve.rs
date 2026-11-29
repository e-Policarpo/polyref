//! Turning one user input (identifier or PDF path) into a library entry.
//! Shared by the CLI and the GUI.

use crate::entry::Entry;
use crate::fetch::Fetcher;
use crate::ident::{self, Identifier};
use crate::pdf;
use anyhow::{Result, bail};
use std::path::Path;

/// How a PDF was identified, for display.
pub struct PdfMatch {
    pub id: Identifier,
    pub note: String,
    /// True when the identifier came from a search rather than the file itself.
    pub needs_review: bool,
}

/// Identifier for a PDF: embedded metadata/text first, then a verified Crossref search.
pub fn resolve_pdf(fetcher: &Fetcher, path: &Path) -> Result<PdfMatch> {
    let info = pdf::inspect(path)?;
    if let Some(id) = info.id {
        let note = format!("{id} (from {})", info.source);
        return Ok(PdfMatch { id, note, needs_review: false });
    }
    for hint in &info.search_hints {
        if let Some(doi) = fetcher.search(hint)? {
            return Ok(PdfMatch {
                note: format!("DOI {doi} (Crossref search for {hint:?}; please verify)"),
                id: Identifier::Doi(doi),
                needs_review: true,
            });
        }
    }
    bail!("no DOI or arXiv id found and no confident search match; add it by identifier and attach the PDF")
}

pub struct Resolved {
    pub entry: Entry,
    /// Extra information about how the input was resolved (PDF matches).
    pub note: Option<String>,
    pub needs_review: bool,
}

/// Detect, look up and build an entry for one input. Does not touch the library.
pub fn fetch_input(fetcher: &Fetcher, input: &str) -> Result<Resolved> {
    let (id, file, note, needs_review) = match ident::detect(input)? {
        Identifier::Pdf(p) => {
            let m = resolve_pdf(fetcher, &p)?;
            (m.id, Some(p.canonicalize()?), Some(m.note), m.needs_review)
        }
        other => (other, None, None, false),
    };
    let mut entry = match &id {
        Identifier::Doi(d) => fetcher.doi(d)?,
        Identifier::Arxiv(a) => fetcher.arxiv(a)?,
        Identifier::Isbn(i) => fetcher.isbn(i)?,
        Identifier::Pdf(_) => unreachable!("PDFs are resolved to identifiers above"),
    };
    entry.file = file;
    Ok(Resolved { entry, note, needs_review })
}
