# Polyref

A small reference manager written in Rust, with a command-line tool (`polyref`)
and a desktop app (`polyref-gui`). Give it DOIs, ISBNs,
arXiv ids or PDFs; it keeps a library and writes BibTeX for whichever entries you select.

## Install

### Installer package (no Rust needed)

Download a `.pkg` from [Releases](https://github.com/e-Policarpo/polyref/releases):

| Package | For | Branch |
|---|---|---|
| `Polyref-<version>-arm64.pkg` | Apple Silicon Macs (M1 and later), native | `arm64` |
| `Polyref-<version>-x86_64.pkg` | Intel Macs; also runs on Apple Silicon via Rosetta | `main` |

The package is not signed by an Apple Developer ID, so macOS blocks it the first
time: open it, dismiss the warning, then go to **System Settings → Privacy & Security**
and click **Open Anyway**. It installs `Polyref.app` into `/Applications`.

### From source

```sh
cargo install --path .                        # CLI
scripts/bundle-macos.sh /Applications         # desktop app
scripts/make-pkg.sh                           # installer → target/Polyref-<version>-<arch>.pkg
```

`main` builds x86_64 and the `arm64` branch builds native Apple Silicon binaries
(set `POLYREF_TARGET` to override). The two branches share all code; only the
default build target differs.

## Desktop app

```sh
cargo run --release --bin polyref-gui      # run directly
scripts/bundle-macos.sh /Applications      # build Polyref.app (and optionally install it)
```

- Type DOIs / ISBNs / arXiv ids in the top box and press Enter, use **Add PDFs…**,
  or drop PDFs onto the window. Lookups run in the background, one at a time.
- Sidebar: filter by tag. While a tag is selected, new entries get that tag.
- Table: click a column header to sort; tick rows (or ⌘-click) to select them;
  double-click opens the attached PDF.
- **Export selected…** / **Copy BibTeX** for the ticked rows; **Export shown…** for the
  current filter.
- Details panel: links, tags, attach/open the PDF, edit any field or the citation key,
  remove, and a live BibTeX preview.
- Entries found by Crossref search (not by the PDF itself) are tagged `to-verify`.
- Icon: `assets/icon.svg` is the source (classic polyamory flag palette). Edit it in
  [macSVG](https://github.com/dsward2/macSVG) (`open -a macSVG assets/icon.svg`), then run
  `scripts/make-icon.sh` to regenerate `icon.png`/`AppIcon.icns` (macOS built-ins only)
  and `scripts/bundle-macos.sh /Applications` to reinstall.
- The app and the CLI share the same library file; changes made by one are picked up
  by the other.

## Command line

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
