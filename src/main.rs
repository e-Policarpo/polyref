//! Polyref — a small reference manager that turns DOIs, ISBNs, arXiv ids and
//! PDFs into a library and exports BibTeX for any selection of it.

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use polyref::entry::Entry;
use polyref::library::{self, Library};
use polyref::{fetch, resolve};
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
    /// List citation styles (journals, built-in, bundled, your own .csl files)
    Styles {
        /// Only styles whose name or id contains this text
        query: Option<String>,
        /// Print only the CSL ids of hayagriva's built-in styles (for scripts/update-styles.py)
        #[arg(long, hide = true)]
        builtin_ids: bool,
    },
    /// Show or set the library's citation style
    Style {
        /// Style id from `polyref styles` (e.g. american-physics-society, "journal:Nano Letters")
        id: Option<String>,
    },
    /// Format a citation and its reference list
    Cite {
        #[arg(required = true)]
        keys: Vec<String>,
        /// Style id (default: the library's style)
        #[arg(short, long)]
        style: Option<String>,
        /// Output HTML instead of plain text
        #[arg(long)]
        html: bool,
    },
    /// Apple Pages integration
    Pages {
        #[command(subcommand)]
        command: PagesCommand,
    },
    /// Print the library file location
    Path,
}

#[derive(Subcommand)]
enum PagesCommand {
    /// Make a formatted copy of a Pages document: {@key} placeholders become
    /// citations and {@bibliography} becomes the reference list
    Format {
        document: PathBuf,
        /// Style id (default: the library's style)
        #[arg(short, long)]
        style: Option<String>,
        /// Output document [default: "<name> (formatted).pages"]
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Re-format a Pages document every time it is saved (runs until Ctrl-C)
    Watch {
        document: PathBuf,
        /// Style id (default: the library's style, re-read on every run)
        #[arg(short, long)]
        style: Option<String>,
        /// Output document [default: "<name> (formatted).pages"]
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Add "Polyref – Insert Citation" to Pages' Services menu
    InstallQuickAction {
        /// Polyref app executable that provides the picker
        #[arg(long, default_value = "/Applications/Polyref.app/Contents/MacOS/Polyref")]
        picker: PathBuf,
    },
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
                match resolve::resolve_pdf(&fetcher, p) {
                    Ok(m) => println!("{}\t{}", p.display(), m.note),
                    Err(e) => println!("{}\tnot identified: {e:#}", p.display()),
                }
            }
        }
        Command::Styles { query, builtin_ids } => {
            let cat = polyref::cite::catalog();
            if builtin_ids {
                for st in cat.iter().filter(|s| s.group == polyref::cite::Group::BuiltIn) {
                    println!("{}", st.id);
                }
                return Ok(());
            }
            let q = query.map(|q| q.to_lowercase());
            let current = lib.style_id();
            for st in cat {
                if q.as_ref().is_some_and(|q| !st.name.to_lowercase().contains(q) && !st.id.to_lowercase().contains(q)) {
                    continue;
                }
                let group = match st.group {
                    polyref::cite::Group::Journal => "journal",
                    polyref::cite::Group::BuiltIn => "built-in",
                    polyref::cite::Group::Bundled => "bundled",
                    polyref::cite::Group::User => "yours",
                };
                let mark = if st.id == current { "*" } else { " " };
                match &st.parent {
                    Some(p) => println!("{mark} {:<9} {:<50} → {p}", group, st.id),
                    None => println!("{mark} {:<9} {:<50} {}", group, st.id, st.name),
                }
            }
        }
        Command::Style { id } => match id {
            None => println!("{} ({})", lib.style_id(), polyref::cite::style_name(&lib.style_id())),
            Some(id) => {
                polyref::cite::load_style(&id)?; // validate
                lib.style = Some(id.clone());
                lib.save()?;
                eprintln!("style set to {id} ({})", polyref::cite::style_name(&id));
            }
        },
        Command::Cite { keys, style, html } => {
            let style = style.unwrap_or_else(|| lib.style_id());
            let out = polyref::cite::cite_keys(&lib, &style, &keys)?;
            if !out.missing.is_empty() {
                eprintln!("not in library: {}", out.missing.join(", "));
            }
            let render = |r: &polyref::cite::Rich| if html { polyref::cite::html(r) } else { polyref::cite::plain(r) };
            if let Some(c) = out.citations.first() {
                println!("{}", render(c).trim_start_matches('\u{a0}'));
            }
            println!();
            for (_, r) in &out.bibliography {
                println!("{}", render(r));
            }
        }
        Command::Pages { command } => match command {
            PagesCommand::Format { document, style, output } => {
                let opts = polyref::pages::Options { style_id: style.unwrap_or_else(|| lib.style_id()), output, background: false };
                eprintln!("formatting with {} …", polyref::cite::style_name(&opts.style_id));
                let r = polyref::pages::format_document(&lib, &document, &opts)?;
                println!("wrote {}", r.output.display());
                println!("{} citations, {} references{}", r.citations, r.references,
                    if r.bibliography_placed { "" } else { " (no {@bibliography} placeholder: reference list not inserted)" });
                if !r.missing.is_empty() {
                    println!("not in library (left as placeholders): {}", r.missing.join(", "));
                }
            }
            PagesCommand::Watch { document, style, output } => {
                if !document.exists() {
                    bail!("{} not found", document.display());
                }
                let mut watcher = polyref::pages::SaveWatcher::new(&document);
                eprintln!("watching {} — re-formats after every save; Ctrl-C to stop", document.display());
                let mut run = true; // bring the copy up to date once at start
                loop {
                    if run {
                        if lib.changed_on_disk() {
                            lib.reload()?;
                        }
                        let opts = polyref::pages::Options {
                            style_id: style.clone().unwrap_or_else(|| lib.style_id()),
                            output: output.clone(),
                            background: true,
                        };
                        let now = chrono::Local::now().format("%H:%M:%S");
                        match polyref::pages::format_document(&lib, &document, &opts) {
                            Ok(r) => {
                                let missing = if r.missing.is_empty() { String::new() } else { format!("; not in library: {}", r.missing.join(", ")) };
                                println!("{now}  {} citations, {} references → {}{missing}", r.citations, r.references, r.output.display());
                            }
                            Err(e) => eprintln!("{now}  error: {e:#}"),
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    run = watcher.due(std::time::Instant::now(), polyref::pages::user_is_idle());
                }
            }
            PagesCommand::InstallQuickAction { picker } => {
                if !picker.exists() {
                    bail!("{} not found; install Polyref.app first or pass --picker", picker.display());
                }
                let p = polyref::pages::install_quick_action(&picker)?;
                println!("installed {}", p.display());
                println!("In Pages: Pages menu → Services → {}.", polyref::pages::QUICK_ACTION_NAME);
                println!("Give it a shortcut in System Settings → Keyboard → Keyboard Shortcuts → Services → Text.");
            }
        },
        Command::Path => println!("{}", lib.path().display()),
    }
    Ok(())
}

fn add(lib: &mut Library, inputs: &[String], tags: &[String], key: Option<String>) -> Result<()> {
    let fetcher = fetch::Fetcher::new()?;
    let mut failures = 0;

    for input in inputs {
        let result = resolve::fetch_input(&fetcher, input).map(|r| {
            if let Some(note) = &r.note {
                eprintln!("  {input} → {note}");
            }
            r.entry
        });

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
