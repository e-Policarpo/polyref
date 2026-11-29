//! Finding out what a PDF is.
//!
//! 1. The document-level XMP metadata (`prism:doi` etc.) referenced from the PDF
//!    catalog. Only the catalog's packet is trusted: publishers' PDFs often carry
//!    stale XMP from embedded figures or templates with someone else's DOI.
//! 2. Text of the first pages, page by page: DOI, then arXiv id. Only the first
//!    pages are searched so that DOIs in the reference list are not picked up.
//! 3. Nothing found: the caller can fall back to a bibliographic search using the
//!    `search_hints` (PDF title metadata, file name).

use crate::ident::{self, Identifier};
use anyhow::{Context, Result, anyhow};
use pdf_extract::{Document, Object, PlainTextOutput};
use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;

const PAGES_TO_SEARCH: u32 = 2;

static XMP_DOI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)<(?:prism:doi|pdfx:doi|crossmark:doi)>\s*(?:doi:)?(10\.\d{4,9}/[^<\s]+)\s*<|dc:identifier>\s*(?:<rdf:\w+>\s*<rdf:li>)?\s*doi:(10\.\d{4,9}/[^<\s]+)",
    )
    .unwrap()
});

#[derive(Debug, Default)]
pub struct PdfInfo {
    pub id: Option<Identifier>,
    /// Where the identifier came from (for messages).
    pub source: &'static str,
    /// Candidate queries for a bibliographic search, best first.
    pub search_hints: Vec<String>,
}

pub fn inspect(path: &Path) -> Result<PdfInfo> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let mut info = PdfInfo::default();

    // lopdf/pdf-extract can panic on unusual fonts; contain that, quietly.
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let parsed = std::panic::catch_unwind(|| -> Result<(Option<String>, Option<String>, Vec<String>)> {
        let mut doc = Document::load_mem(&bytes).map_err(|e| anyhow!("cannot parse PDF: {e}"))?;
        if doc.is_encrypted() {
            let _ = doc.decrypt(""); // most "encrypted" papers only restrict printing/copying
        }
        let xmp = catalog_xmp(&doc);
        let title = info_title(&doc);
        let pages = (1..=PAGES_TO_SEARCH).map_while(|p| page_text(&doc, p)).collect();
        Ok((xmp, title, pages))
    });
    std::panic::set_hook(previous_hook);
    let (xmp, title, pages) = match parsed {
        Ok(r) => r?,
        Err(_) => (None, None, vec![]),
    };

    if let Some(doi) = xmp.as_deref().and_then(|x| {
        XMP_DOI
            .captures(x)
            .and_then(|c| c.get(1).or_else(|| c.get(2)))
            .map(|m| ident::clean_doi(m.as_str()))
    }) {
        info.id = Some(Identifier::Doi(doi));
        info.source = "XMP metadata";
    } else if let Some(doi) = pages.iter().find_map(|t| ident::find_doi(t)) {
        info.id = Some(Identifier::Doi(doi));
        info.source = "first-page text";
    } else if let Some(ax) = pages.iter().find_map(|t| ident::find_arxiv(t)) {
        info.id = Some(Identifier::Arxiv(ax));
        info.source = "first-page text";
    }

    if let Some(t) = title.filter(|t| plausible_title(t)) {
        info.search_hints.push(t);
    }
    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
        info.search_hints.push(stem.replace(['_', '+'], " "));
    }
    Ok(info)
}

fn catalog_xmp(doc: &Document) -> Option<String> {
    let catalog = doc.catalog().ok()?;
    let stream = catalog.get_deref(b"Metadata", doc).ok()?.as_stream().ok()?;
    let data = stream.decompressed_content().unwrap_or_else(|_| stream.content.clone());
    Some(String::from_utf8_lossy(&data).into_owned())
}

fn info_title(doc: &Document) -> Option<String> {
    let info = doc.trailer.get_deref(b"Info", doc).ok()?.as_dict().ok()?;
    match info.get_deref(b"Title", doc).ok()? {
        Object::String(bytes, _) => Some(decode_pdf_string(bytes)),
        _ => None,
    }
}

/// PDF text strings are UTF-16BE with a BOM, or PDFDocEncoding (≈ Latin-1).
fn decode_pdf_string(b: &[u8]) -> String {
    if b.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = b[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units)
    } else if b.starts_with(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(&b[3..]).into_owned()
    } else {
        b.iter().map(|&c| c as char).collect()
    }
    .trim()
    .to_string()
}

/// Rejects the junk producers put in /Title ("Microsoft Word - draft3.docx", "untitled", ...).
fn plausible_title(t: &str) -> bool {
    let lower = t.to_lowercase();
    let junk = ["microsoft word", "untitled", ".doc", ".tex", ".dvi", ".pdf", "powerpoint"];
    t.split_whitespace().count() >= 3 && !junk.iter().any(|j| lower.contains(j))
}

fn page_text(doc: &Document, page: u32) -> Option<String> {
    let mut s = String::new();
    let mut out = PlainTextOutput::new(&mut s);
    pdf_extract::output_doc_page(doc, &mut out, page).ok()?;
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xmp_patterns() {
        let c = XMP_DOI.captures("...<prism:doi>10.1038/s41586-020-2649-2</prism:doi>...").unwrap();
        assert_eq!(&c[1], "10.1038/s41586-020-2649-2");
        let c = XMP_DOI.captures("<dc:identifier>doi:10.1103/PhysRevB.99.1</dc:identifier>").unwrap();
        assert_eq!(&c[2], "10.1103/PhysRevB.99.1");
    }

    #[test]
    fn pdf_strings() {
        assert_eq!(decode_pdf_string(&[0xFE, 0xFF, 0, b'H', 0, b'i']), "Hi");
        assert_eq!(decode_pdf_string(b"Caf\xe9"), "Café");
    }

    #[test]
    fn titles() {
        assert!(plausible_title("Topological Insulator Materials Review"));
        assert!(!plausible_title("Microsoft Word - paper_v3.docx"));
        assert!(!plausible_title("PRB"));
    }
}
