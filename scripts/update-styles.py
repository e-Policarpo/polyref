"""Refresh the bundled journal → citation-style table from the official CSL repository.

For each journal slug below, fetch its CSL file (a "dependent" style that just points
to a parent style, or an independent style). Parents that hayagriva doesn't ship are
downloaded into assets/styles/. Writes assets/journals.tsv: journal title, parent id.

    polyref styles --builtin-ids > /tmp/ids.txt && python3 -I scripts/update-styles.py /tmp/ids.txt

CSL styles are © their authors, licensed CC BY-SA 3.0 (see assets/styles/LICENSE.md).
"""

import json
import re
import sys
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
STYLES = ROOT / "assets" / "styles"
RAW = "https://raw.githubusercontent.com/citation-style-language/styles/master/"

# Usage detail: pass a file listing the CSL ids hayagriva already ships (one per line;
# `polyref styles --builtin-ids` prints it) so those parents are not downloaded again.
JOURNALS = """
physical-review-letters physical-review-a physical-review-b physical-review-c physical-review-d
physical-review-e physical-review-x physical-review-research physical-review-materials
physical-review-applied physical-review-fluids prx-quantum reviews-of-modern-physics
applied-physics-letters journal-of-applied-physics the-journal-of-chemical-physics aip-advances
review-of-scientific-instruments journal-of-mathematical-physics physics-of-fluids physics-of-plasmas
new-journal-of-physics journal-of-physics-condensed-matter journal-of-physics-d-applied-physics
2d-materials nanotechnology reports-on-progress-in-physics materials-research-express
europhysics-letters epl-europhysics-letters quantum scipost-physics
nature nature-physics nature-materials nature-nanotechnology nature-photonics nature-communications
nature-chemistry nature-electronics nature-reviews-materials nature-reviews-physics nature-energy
nature-methods nature-biotechnology nature-genetics nature-geoscience nature-climate-change
nature-machine-intelligence nature-computational-science scientific-reports communications-physics
communications-materials communications-chemistry npj-quantum-materials npj-computational-materials
npj-2d-materials-and-applications
science science-advances pnas proceedings-of-the-national-academy-of-sciences
journal-of-high-energy-physics the-astrophysical-journal monthly-notices-of-the-royal-astronomical-society
astronomy-and-astrophysics optica optics-express optics-letters
surface-science applied-surface-science ultramicroscopy journal-of-synchrotron-radiation
journal-of-applied-crystallography acta-crystallographica-section-b
journal-of-vacuum-science-and-technology-a journal-of-vacuum-science-and-technology-b
solid-state-communications journal-of-magnetism-and-magnetic-materials thin-solid-films
journal-of-crystal-growth journal-of-alloys-and-compounds carbon acta-materialia materials-today
physica-status-solidi-b physica-status-solidi-rrl
journal-of-the-american-chemical-society nano-letters acs-nano the-journal-of-physical-chemistry-c
the-journal-of-physical-chemistry-letters the-journal-of-physical-chemistry-a
the-journal-of-physical-chemistry-b chemistry-of-materials acs-applied-materials-and-interfaces
acs-applied-nano-materials acs-photonics acs-energy-letters chemical-reviews langmuir inorganic-chemistry
angewandte-chemie-international-edition chemical-science chemical-communications
physical-chemistry-chemical-physics journal-of-materials-chemistry-a journal-of-materials-chemistry-c
nanoscale advanced-materials advanced-functional-materials small advanced-energy-materials
advanced-science advanced-optical-materials journal-of-materials-science chemistry-a-european-journal
cell molecular-cell neuron elife plos-one plos-biology plos-computational-biology
nucleic-acids-research bioinformatics genome-research the-embo-journal
the-new-england-journal-of-medicine the-lancet jama bmj
ieee-transactions-on-pattern-analysis-and-machine-intelligence ieee-transactions-on-information-theory
ieee-transactions-on-neural-networks-and-learning-systems ieee-access ieee-transactions-on-signal-processing
communications-of-the-acm acm-computing-surveys journal-of-machine-learning-research
lecture-notes-in-computer-science artificial-intelligence machine-learning pattern-recognition
neurocomputing information-sciences neural-networks computer-physics-communications
journal-of-computational-physics siam-journal-on-numerical-analysis siam-journal-on-scientific-computing
annals-of-mathematics communications-in-mathematical-physics inventiones-mathematicae
geophysical-research-letters journal-of-geophysical-research-solid-earth earth-and-planetary-science-letters
environmental-science-and-technology
brazilian-journal-of-physics
acta-crystallographica-section-a-foundations-and-advances
acta-crystallographica-section-b-structural-science-crystal-engineering-and-materials
journal-of-vacuum-science-and-technology-a-vacuum-surfaces-and-films
journal-of-vacuum-science-and-technology-b-microelectronics-and-nanometer-structures
""".split()

# Journals with no file of their own in the CSL repository that officially use
# their publisher's house style. Only add entries you can confirm.
MANUAL = {
    "Nature Electronics": "nature", "Nature Energy": "nature", "Nature Reviews Materials": "nature",
    "Nature Reviews Physics": "nature", "Nature Machine Intelligence": "nature",
    "Nature Computational Science": "nature", "Communications Physics": "nature",
    "Communications Materials": "nature", "Communications Chemistry": "nature",
    "npj Quantum Materials": "nature", "npj Computational Materials": "nature",
    "npj 2D Materials and Applications": "nature",
    "PRX Quantum": "american-physics-society", "Reviews of Modern Physics": "american-physics-society",
    "Angewandte Chemie International Edition": "angewandte-chemie",
    "Communications of the ACM": "association-for-computing-machinery",
    "ACM Computing Surveys": "association-for-computing-machinery",
    "Lecture Notes in Computer Science": "springer-lecture-notes-in-computer-science",
}


def fetch(path):
    try:
        with urllib.request.urlopen(RAW + path, timeout=30) as r:
            return r.read().decode("utf-8")
    except urllib.error.HTTPError as e:
        if e.code == 404:
            return None
        raise


def title_of(xml):
    m = re.search(r"<title>(.*?)</title>", xml, re.S)
    return re.sub(r"\s+", " ", m.group(1)).strip().replace("&amp;", "&") if m else None


def parent_of(xml):
    m = re.search(r'<link[^>]*href="http://www\.zotero\.org/styles/([^"]+)"[^>]*rel="independent-parent"', xml)
    if not m:
        m = re.search(r'<link[^>]*rel="independent-parent"[^>]*href="http://www\.zotero\.org/styles/([^"]+)"', xml)
    return m.group(1) if m else None


def main():
    builtin = set(Path(sys.argv[1]).read_text().split()) if len(sys.argv) > 1 else set()
    STYLES.mkdir(parents=True, exist_ok=True)
    rows, missing = [], []
    needed = set()
    for slug in dict.fromkeys(JOURNALS):
        xml = fetch(f"dependent/{slug}.csl")
        if xml:
            parent = parent_of(xml)
        else:
            xml = fetch(f"{slug}.csl")
            parent = slug if xml else None
        if not xml or not parent:
            missing.append(slug)
            continue
        if parent not in builtin:
            needed.add(parent)
        rows.append((title_of(xml), parent))
        print(f"  {slug:60} → {parent}", file=sys.stderr)

    for parent in sorted(needed):
        dest = STYLES / f"{parent}.csl"
        if not dest.exists():
            xml = fetch(f"{parent}.csl")
            if xml is None:
                print(f"  ! parent {parent} not found", file=sys.stderr)
                continue
            dest.write_text(xml)
        print(f"  bundled parent {parent}", file=sys.stderr)

    rows += list(MANUAL.items())
    rows = sorted(set(r for r in rows if r[0]), key=lambda r: r[0].lower())
    (ROOT / "assets" / "journals.tsv").write_text(
        "# journal title\tparent style id (CSL). Generated by scripts/update-styles.py\n"
        + "".join(f"{t}\t{p}\n" for t, p in rows)
    )
    print(f"{len(rows)} journals, {len(needed)} bundled parents; not found: {' '.join(missing)}", file=sys.stderr)


if __name__ == "__main__":
    main()
