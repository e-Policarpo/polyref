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

### Updates

On startup the desktop app asks GitHub for the latest release. Without an
internet connection (or if GitHub can't be reached) it skips the check silently.
When a newer version exists, you choose: **Update** downloads the installer for
your Mac, verifies its SHA-256 checksum against the release and opens it (Polyref
quits so it can be replaced; the library is kept), **Keep current version** asks
again next launch, and **Skip this version** stops offering that release. An Intel
build running under Rosetta is offered the native arm64 package.

Publishing an update = bumping `version` in `Cargo.toml` and attaching both
`Polyref-<version>-<arch>.pkg` files to a GitHub release tagged `v<version>`.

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
- Sidebar: filter by tag. Click several tags to show only references that have *all*
  of them (intersection); the counts next to each tag narrow to the current selection,
  so they show what you would get by adding that tag. While tags are selected, new
  entries get all of them.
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

## Citations and Apple Pages

Pick a citation style in the app (toolbar **Style**) or with `polyref style <id>`.
The list has **143 journals** mapped to their official style (Phys. Rev. Lett., Nano
Letters, Nature Communications, JACS, Adv. Mater., Cell, IEEE TPAMI, …) and ~100
styles (APS, AIP, IOP, ACS, RSC, Nature, Science, PNAS, IEEE, ACM, Springer, Elsevier,
APA, Chicago, Vancouver, ABNT, …). Any other [CSL style](https://www.zotero.org/styles)
works too: drop its `.csl` file into `~/Library/Application Support/polyref/styles/`.

**Writing a document in Pages**

1. Where a citation goes, type a placeholder: `{@ando2013topological}`, or several:
   `{@ando2013topological; @abbott2016observation}`.
2. Where the reference list goes, type `{@bibliography}`.
3. In Polyref: **Pages ▾ → Format Pages document…** (or
   `polyref pages format Thesis.pages --style "journal:Physical Review B"`).

Polyref writes **`Thesis (formatted).pages`** next to the original, with numbered or
author–year citations and the formatted reference list (italics and bold kept). The
original keeps its placeholders, so you can keep writing and re-format, or switch
style, at any time. Unknown keys stay visible as `{@key}`.

**Services menu**: **Pages ▾ → Install Polyref in Pages’ Services menu…** adds two
items under *Pages → Services*:

- **Polyref – Insert Citation** opens a small picker; Enter inserts the placeholder (or
  a formatted citation / full reference) at the cursor. *Citation* is greyed out for
  numbered styles ([1], ¹, also alphabetically numbered ones like ACM): numbers depend
  on the rest of the document, so use placeholders there.
- **Polyref – Format Document** formats the document you are in, without opening
  Polyref: it saves the document if it has unsaved edits, writes
  `Name (formatted).pages` and reports the result in a notification. Run from a
  formatted copy, it re-formats that copy's original.

Give them keyboard shortcuts in *System Settings → Keyboard → Keyboard Shortcuts →
Services*. After updating Polyref, install the items again so they point at the new app.
In the main window, **Cite ▾** and **Copy citation / Copy references** copy rich text
you can paste into Pages, Keynote, Mail, etc.

Notes: the first time, macOS asks to let Polyref control Pages (*Privacy & Security →
Automation*). Only the document body is processed (not footnotes, text boxes or
tables). Pages' scripting cannot apply superscript, so superscript styles (Nature,
ACS, …) use Unicode superscript digits (¹²³). Save the document before formatting.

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
polyref list --tag thesis --tag stm        # entries with both tags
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

# Published versions of arXiv preprints
polyref published 1809.07926 ando2013topological   # arXiv ids or library keys
polyref published --all                  # every arXiv-only entry in the library
polyref published --all --update         # replace them with the journal version

# Where the library lives (see Library below)
polyref library                          # location, PDFs inside/outside, sync conflicts
polyref library move ~/Documents/Doutorado/Artigos
polyref library use "~/Documents/…/Polyref Library.json"   # on another Mac
polyref library reset

# Citations
polyref styles "phys rev"         # find a style or journal
polyref style "journal:Nano Letters"   # set the library's style
polyref cite ando2013topological abbott2016observation [--html]
polyref pages format Thesis.pages [--style american-physics-society]
polyref pages install-quick-action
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
`$POLYREF_LIBRARY`, the library chosen with `polyref library move/use` (or the
app's **Move…** / **Open…** buttons), or `~/Library/Application Support/polyref/library.json`
(macOS). The choice is per device (`config.json` next to the built-in library).

PDF paths inside the library's folder are stored relative to it. Move the library
into a folder that syncs — e.g. your paper folder in iCloud Drive — and it works on
every device that syncs the folder: `polyref library move <dir>` writes
`<dir>/Polyref Library.json` and leaves the old file in place. PDFs outside the
folder keep absolute paths and only open on the device that has them
(`--copy-pdfs` copies them into `<dir>/PDFs`). If two devices edit the library at
once, iCloud keeps both as `Polyref Library 2.json`; `polyref library` lists such
copies.

## Published versions of arXiv preprints

`polyref published` asks, in order of trust: the arXiv record (DOI/journal reference
added by the authors), DataCite's link for `10.48550/arXiv.<id>`, OpenAlex, Semantic
Scholar (skipped when it rate-limits), and a strict Crossref title + first-author
search (catches conference papers never updated on arXiv). A match is *high*
confidence when the authors stated it or two sources agree, *medium* otherwise.
`--update` applies high-confidence matches (`--force` adds medium ones), keeping the
key, tags and PDF and recording the arXiv id as `eprint`. Venues without DOIs
(NeurIPS, ICLR, JMLR) are reported with their landing page.

Citation keys are `firstauthorYEARfirstword` (ASCII-folded, e.g. `muller2021quantum`),
with `a`, `b`, … appended on collisions. Adding a work already in the library
(same DOI, ISBN or arXiv id) is skipped.

## Environment

- `POLYREF_LIBRARY` — library file path.
- `POLYREF_MAILTO` — optional contact address sent in the User-Agent; Crossref
  routes such requests to its faster "polite" pool. Requests are retried with
  backoff when rate-limited.
- `POLYREF_NO_UPDATE_CHECK` — set to disable the startup update check.
- `POLYREF_UPDATE_URL` — release JSON to check instead of GitHub (for testing).

## Development

- `cargo test`: unit tests (no network, no Pages).
- `cargo run --example pages_smoke -- <library.json> <doc.pages> [style]`: end-to-end
  check of the Pages pass (opens Pages).
- `POLYREF_UPDATE_URL=… cargo run --example update_check [-- --download]`: exercise the
  updater against a local release JSON.
- `scripts/update-styles.py`: refresh the bundled journal table and styles from the CSL
  repository (styles are CC BY-SA 3.0, see `assets/styles/LICENSE.md`).

## Output notes

- UTF-8 is written as-is (fine for biber/biblatex; classic BibTeX may need `inputenc`).
- `& % $ # _` are escaped, except in `doi`, `url`, `eprint`, `file`, and inside
  `$…$` math already present in titles (e.g. arXiv's `Bi$_2$Se$_3$`).
- Tags are exported as `keywords`.
