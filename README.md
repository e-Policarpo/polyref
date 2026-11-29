# Polyref

A small command-line reference manager written in Rust. Give it DOIs, ISBNs,
arXiv ids or PDFs; it keeps a library and writes BibTeX for whichever entries you select.

## Install

```sh
cargo install --path .
```

## Usage

```sh
# Add references: mix identifiers and PDFs freely
polyref add 10.1103/PhysRevLett.116.061102 arXiv:1706.03762 978-0-03-083993-1
polyref add ~/Papers/*.pdf --tag thesis

# See what a PDF resolves to without adding it
polyref identify paper.pdf

# Browse
polyref list                      # alias: ls
polyref list --tag thesis --query "topological 2013"
polyref show ando2013topological

# Export BibTeX
polyref export ando2013topological vaswani2017attention -o refs.bib
polyref export --tag thesis -o thesis.bib
polyref export --interactive -o picked.bib   # checklist picker
polyref export --all > library.bib

# Organise
polyref tag ando2013topological --add review --remove todo
polyref attach ando2013topological ~/Papers/ando.pdf
polyref rekey ando2013topological ando2013
polyref remove ando2013           # alias: rm
polyref path                      # where the library lives
```

## Accepted inputs

| Input | Examples | Source |
|---|---|---|
| DOI | `10.1038/nature14539`, `doi:…`, `https://doi.org/…` | doi.org content negotiation (Crossref, DataCite, …) |
| arXiv | `1706.03762`, `arXiv:cond-mat/0410550`, `https://arxiv.org/abs/…` | DataCite DOI `10.48550/arXiv.<id>` |
| ISBN | ISBN-10 or -13, hyphens optional, checksum verified | Open Library, then Google Books |
| PDF | any `.pdf` path | see below |

PDFs are identified in this order:

1. DOI in the document-level XMP metadata (only the packet referenced from the PDF
   catalog — publishers' files often carry stale XMP from embedded figures).
2. DOI, then arXiv id, in the text of the first two pages.
3. Crossref bibliographic search on the PDF's title metadata, then its file name.
   A hit is accepted only if it verifies: matching volume + first page (+ first
   author) for citation-style names like `Anderson, Phys. Rev. 109, 1492 (1958).pdf`,
   or ≥90 % of the title's words. Search matches are flagged "please verify".

The PDF's path is stored with the entry and exported as the `file` field.

## Library

A single JSON file. Location, in order of precedence: `--library FILE`,
`$POLYREF_LIBRARY`, or `~/Library/Application Support/polyref/library.json` (macOS).

Citation keys are `firstauthorYEARfirstword` (ASCII-folded, e.g. `muller2021quantum`),
with `a`, `b`, … appended on collisions. Adding a work already in the library
(same DOI, ISBN or arXiv id) is skipped.

## Environment

- `POLYREF_LIBRARY` — library file path.
- `POLYREF_MAILTO` — optional contact address sent in the User-Agent; Crossref
  routes such requests to its faster "polite" pool. Requests are retried with
  backoff when rate-limited.

## Output notes

- UTF-8 is written as-is (fine for biber/biblatex; classic BibTeX may need `inputenc`).
- `& % $ # _` are escaped, except in `doi`, `url`, `eprint`, `file`, and inside
  `$…$` math already present in titles (e.g. arXiv's `Bi$_2$Se$_3$`).
- Tags are exported as `keywords`.
