//! Polyref — a small reference manager that turns DOIs, ISBNs, arXiv ids and
//! PDFs into a library and exports BibTeX for any selection of it.

mod entry;
mod fetch;
mod ident;
mod library;
mod metadata;
mod pdf;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use entry::Entry;
use ident::Identifier;
use library::Library;
use std::io::Write;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "polyref", version, about = "Reference manager: DOI / ISBN / arXiv / PDF in, BibTeX out")]
struct Cli {
    /// Library file [default: $POLYREF_LIBRARY or the platform data dir]
    #[arg(long, global = true, value_name = "FILE")]
    library: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Add references from DOIs, ISBNs, arXiv ids/URLs or PDF files
    Add {
        /// Identifiers or PDF paths (mix freely)
        #[arg(required = true)]
        inputs: Vec<String>,
        /// Tag(s) to apply to every added entry
        #[arg(short, long = "tag")]
        tags: Vec<String>,
        /// Citation key to use (only with a single input)
        #[arg(short, long)]
        key: Option<String>,
    },
    /// List entries in the library
    #[command(alias = "ls")]
    List {
        #[command(flatten)]
        filter: Filter,
    },
    /// Print the BibTeX for one or more entries
    Show { keys: Vec<String> },
    /// Write BibTeX for a selection of entries
    Export {
        #[command(flatten)]
        select: Selection,
        /// Output .bib file (stdout if omitted)
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Remove entries
    #[command(alias = "rm")]
    Remove {
        #[arg(required = true)]
        keys: Vec<String>,
    },
    /// Add or remove tags on an entry
    Tag {
        key: String,
        /// Tags to add
        #[arg(short, long)]
        add: Vec<String>,
        /// Tags to remove
        #[arg(short, long)]
        remove: Vec<String>,
    },
    /// Attach a local PDF to an entry (written as the `file` field)
    Attach { key: String, pdf: PathBuf },
    /// Rename an entry's citation key
    Rekey { old: String, new: String },
    /// Show what identifier a PDF resolves to, without adding it
    Identify {
        #[arg(required = true)]
        pdfs: Vec<PathBuf>,
    },
    /// Print the library file location
    Path,
}

#[derive(Args)]
struct Filter {
    /// Only entries with this tag (repeatable; all must match)
    #[arg(short, long = "tag")]
    tags: Vec<String>,
    /// Words that must all appear in key/author/title/journal/year
    #[arg(short, long)]
    query: Option<String>,
}

#[derive(Args)]
struct Selection {
    /// Citation keys to export
    keys: Vec<String>,
    /// Export the whole library
    #[arg(long, conflicts_with = "keys")]
    all: bool,
    #[command(flatten)]
    filter: Filter,
    /// Pick entries from a checklist
    #[arg(short, long)]
    interactive: bool,
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let path = cli.library.unwrap_or_else(library::default_path);
    let mut lib = Library::open(&path)?;

    match cli.command {
        Command::Add { inputs, tags, key } => {
            if key.is_some() && inputs.len() > 1 {
                bail!("--key can only be used with a single input");
            }
            add(&mut lib, &inputs, &tags, key)?;
        }
        Command::List { filter } => {
            let entries = lib.filter(filter.query.as_deref(), &filter.tags);
            if entries.is_empty() {
                eprintln!("no entries");
            }
            let w = entries.iter().map(|e| e.key.len()).max().unwrap_or(0);
            for e in entries {
                let tags = if e.tags.is_empty() {
                    String::new()
                } else {
                    format!("  [{}]", e.tags.iter().cloned().collect::<Vec<_>>().join(", "))
                };
                println!("{:<w$}  {}{tags}", e.key, e.summary());
            }
        }
        Command::Show { keys } => {
            for k in &keys {
                let e = lib.get(k).with_context(|| format!("no entry {k:?}"))?;
                println!("{}", e.to_bibtex());
            }
        }
        Command::Export { select, output } => {
            let entries = select_entries(&lib, &select)?;
            if entries.is_empty() {
                bail!("nothing selected");
            }
            let bib: String = entries.iter().map(|e| e.to_bibtex()).collect::<Vec<_>>().join("\n");
            match output {
                Some(p) => {
                    std::fs::write(&p, &bib).with_context(|| format!("writing {}", p.display()))?;
                    eprintln!("wrote {} entries to {}", entries.len(), p.display());
                }
                None => std::io::stdout().write_all(bib.as_bytes())?,
            }
        }
        Command::Remove { keys } => {
            for k in &keys {
                match lib.remove(k) {
                    Some(e) => eprintln!("removed {k}: {}", e.summary()),
                    None => eprintln!("no entry {k:?}"),
                }
            }
            lib.save()?;
        }
        Command::Tag { key, add, remove } => {
            let e = lib.get_mut(&key).with_context(|| format!("no entry {key:?}"))?;
            e.tags.extend(add);
            for t in &remove {
                e.tags.remove(t);
            }
            eprintln!("{key}: [{}]", e.tags.iter().cloned().collect::<Vec<_>>().join(", "));
            lib.save()?;
        }
        Command::Attach { key, pdf } => {
            let pdf = pdf.canonicalize().with_context(|| format!("{}", pdf.display()))?;
            lib.get_mut(&key).with_context(|| format!("no entry {key:?}"))?.file = Some(pdf);
            lib.save()?;
        }
        Command::Rekey { old, new } => {
            if lib.get(&new).is_some() {
                bail!("key {new:?} already exists");
            }
            lib.get_mut(&old).with_context(|| format!("no entry {old:?}"))?.key = new;
            lib.save()?;
        }
        Command::Identify { pdfs } => {
            let fetcher = fetch::Fetcher::new()?;
            for p in &pdfs {
                match resolve_pdf(&fetcher, p) {
                    Ok(id) => println!("{}\t{id}", p.display()),
                    Err(e) => println!("{}\tnot identified: {e:#}", p.display()),
                }
            }
        }
        Command::Path => println!("{}", lib.path().display()),
    }
    Ok(())
}

fn add(lib: &mut Library, inputs: &[String], tags: &[String], key: Option<String>) -> Result<()> {
    let fetcher = fetch::Fetcher::new()?;
    let mut failures = 0;

    for input in inputs {
        let result = (|| -> Result<Entry> {
            let id = ident::detect(input)?;
            let (id, file) = match id {
                Identifier::Pdf(p) => (resolve_pdf(&fetcher, &p)?, Some(p.canonicalize()?)),
                other => (other, None),
            };
            let mut e = match &id {
                Identifier::Doi(d) => fetcher.doi(d)?,
                Identifier::Arxiv(a) => fetcher.arxiv(a)?,
                Identifier::Isbn(i) => fetcher.isbn(i)?,
                Identifier::Pdf(_) => unreachable!(),
            };
            e.file = file;
            Ok(e)
        })();

        match result {
            Ok(mut e) => {
                if let Some(dup) = lib.find_duplicate(&e) {
                    eprintln!("skip {input}: already in library as {}", dup.key);
                    continue;
                }
                if let Some(k) = &key {
                    e.key = k.clone();
                }
                e.tags.extend(tags.iter().cloned());
                let summary = e.summary();
                let k = lib.insert(e);
                println!("added {k}: {summary}");
                lib.save()?; // save after each so a later failure loses nothing
            }
            Err(err) => {
                failures += 1;
                eprintln!("failed {input}: {err:#}");
            }
        }
    }
    if failures > 0 {
        bail!("{failures} of {} inputs failed", inputs.len());
    }
    Ok(())
}

/// Identifier for a PDF: embedded metadata/text first, then a verified Crossref search.
fn resolve_pdf(fetcher: &fetch::Fetcher, path: &std::path::Path) -> Result<Identifier> {
    let info = pdf::inspect(path)?;
    let name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    if let Some(id) = info.id {
        eprintln!("  {name} → {id} (from {})", info.source);
        return Ok(id);
    }
    for hint in &info.search_hints {
        if let Some(doi) = fetcher.search(hint)? {
            eprintln!("  {name} → DOI {doi} (Crossref search for {hint:?}; please verify)");
            return Ok(Identifier::Doi(doi));
        }
    }
    bail!("no DOI or arXiv id found and no confident search match; add it by identifier, then `polyref attach <key> <pdf>`")
}

fn select_entries<'a>(lib: &'a Library, s: &Selection) -> Result<Vec<&'a Entry>> {
    let mut entries: Vec<&Entry> = if !s.keys.is_empty() {
        s.keys
            .iter()
            .map(|k| lib.get(k).with_context(|| format!("no entry {k:?}")))
            .collect::<Result<_>>()?
    } else if s.all || s.interactive || s.filter.query.is_some() || !s.filter.tags.is_empty() {
        lib.filter(s.filter.query.as_deref(), &s.filter.tags)
    } else {
        bail!("say which entries to export: keys, --all, --tag, --query or --interactive");
    };

    if s.interactive {
        let items: Vec<String> = entries.iter().map(|e| format!("{}  {}", e.key, e.summary())).collect();
        let picked = dialoguer::MultiSelect::new()
            .with_prompt("Select entries (space to toggle, enter to confirm)")
            .items(&items)
            .interact()?;
        entries = picked.into_iter().map(|i| entries[i]).collect();
    }
    Ok(entries)
}
