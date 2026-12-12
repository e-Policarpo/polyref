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
    /// Find the journal/conference version (with DOI) of arXiv preprints
    Published {
        /// arXiv ids/URLs or citation keys of arXiv entries in the library
        inputs: Vec<String>,
        /// Check every arXiv-only entry in the library
        #[arg(long, conflicts_with = "inputs")]
        all: bool,
        /// Replace library entries with their published version (keeps key, tags and PDF)
        #[arg(long)]
        update: bool,
        /// With --update: also apply medium-confidence matches (one source only)
        #[arg(long, requires = "update")]
        force: bool,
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
    /// Show or change where the library lives (e.g. a folder in iCloud Drive)
    Library {
        #[command(subcommand)]
        command: Option<LibraryCommand>,
    },
}

#[derive(Subcommand)]
enum LibraryCommand {
    /// Move the library into a folder and use it from now on. PDFs inside
    /// that folder are stored relative to it, so the library works on every
    /// device that syncs the folder. The old library file is kept as is.
    Move {
        dir: PathBuf,
        /// Copy PDFs that live outside the folder into <DIR>/PDFs
        #[arg(long)]
        copy_pdfs: bool,
    },
    /// Use an existing library (file, or folder containing "Polyref Library.json") on this device
    Use { path: PathBuf },
    /// Go back to this device's built-in library
    Reset,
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
    /// Add "Polyref – Insert Citation" and "Polyref – Format Document" to Pages' Services menu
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
        Command::Published { inputs, all, update, force } => published(&mut lib, &inputs, all, update, force)?,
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
                let opts = polyref::pages::Options { style_id: style.unwrap_or_else(|| lib.style_id()), output };
                eprintln!("formatting with {} …", polyref::cite::style_name(&opts.style_id));
                let r = polyref::pages::format_document(&lib, &document, &opts)?;
                println!("wrote {}", r.output.display());
                println!("{} citations, {} references{}", r.citations, r.references,
                    if r.bibliography_placed { "" } else { " (no {@bibliography} placeholder: reference list not inserted)" });
                if !r.missing.is_empty() {
                    println!("not in library (left as placeholders): {}", r.missing.join(", "));
                }
            }
            PagesCommand::InstallQuickAction { picker } => {
                if !picker.exists() {
                    bail!("{} not found; install Polyref.app first or pass --picker", picker.display());
                }
                for p in polyref::pages::install_quick_action(&picker)? {
                    println!("installed {}", p.display());
                }
                println!("In Pages: Pages menu → Services → {} / {}.", polyref::pages::QUICK_ACTION_NAME, polyref::pages::FORMAT_ACTION_NAME);
                println!("Give them shortcuts in System Settings → Keyboard → Keyboard Shortcuts → Services.");
            }
        },
        Command::Path => println!("{}", lib.path().display()),
        Command::Library { command } => library_cmd(&mut lib, command)?,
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

/// "a, b, c and 12 more"
fn key_list(keys: &[String]) -> String {
    const MAX: usize = 8;
    let head = keys.iter().take(MAX).cloned().collect::<Vec<_>>().join(", ");
    if keys.len() > MAX { format!("{head} and {} more", keys.len() - MAX) } else { head }
}

fn library_cmd(lib: &mut Library, command: Option<LibraryCommand>) -> Result<()> {
    let env_override = std::env::var("POLYREF_LIBRARY").is_ok_and(|p| !p.is_empty());
    let remember = |p: Option<&std::path::Path>| -> Result<()> {
        library::set_configured_path(p)?;
        if env_override {
            eprintln!("note: POLYREF_LIBRARY is set and takes precedence over this setting");
        }
        Ok(())
    };
    match command {
        None => {
            println!("{}", lib.path().display());
            let st = lib.file_stats();
            println!("{} entries: {} PDFs in the library folder, {} elsewhere on this device, {} missing, {} without PDF",
                lib.entries.len(), st.inside, st.outside.len(), st.missing.len(), st.without_pdf);
            if !st.outside.is_empty() {
                println!("outside the folder (only on this device): {}", key_list(&st.outside));
            }
            if !st.missing.is_empty() {
                println!("missing on this device: {}", key_list(&st.missing));
            }
            let conflicts = lib.sync_conflicts();
            if !conflicts.is_empty() {
                println!("sync conflict copies next to the library (merge or delete them):");
                for c in conflicts {
                    println!("  {}", c.display());
                }
            }
        }
        Some(LibraryCommand::Move { dir, copy_pdfs }) => {
            let old = lib.path().to_path_buf();
            let r = lib.move_to(&dir, copy_pdfs)?;
            remember(Some(&r.path))?;
            println!("library is now {}", r.path.display());
            println!("previous file left in place: {}", old.display());
            if r.copied > 0 {
                println!("copied {} PDFs into {}", r.copied, dir.join("PDFs").display());
            }
            if !r.outside.is_empty() {
                println!("{} PDFs stay outside the folder and will only open on this device (use --copy-pdfs to copy them in): {}",
                    r.outside.len(), key_list(&r.outside));
            }
        }
        Some(LibraryCommand::Use { path }) => {
            let file = library::library_file_in(&path);
            if !file.is_file() {
                bail!("no library at {}", file.display());
            }
            let file = file.canonicalize()?;
            let l = Library::open(&file)?;
            remember(Some(&file))?;
            println!("using {} ({} entries)", file.display(), l.entries.len());
        }
        Some(LibraryCommand::Reset) => {
            remember(None)?;
            println!("using {}", library::builtin_path().display());
        }
    }
    Ok(())
}

fn published(lib: &mut Library, inputs: &[String], all: bool, update: bool, force: bool) -> Result<()> {
    use polyref::ident::{self, Identifier};
    use polyref::published::{self as pubs, Confidence};

    // (arXiv id, library key if it came from the library)
    let mut todo: Vec<(String, Option<String>)> = vec![];
    if all {
        for e in lib.filter(None, &[]) {
            if let Some(id) = pubs::arxiv_id_of(e) {
                todo.push((id, Some(e.key.clone())));
            }
        }
        if todo.is_empty() {
            eprintln!("no arXiv-only entries in the library");
        }
    } else if inputs.is_empty() {
        bail!("give arXiv ids or citation keys, or --all");
    }
    for input in inputs {
        if let Some(e) = lib.get(input) {
            let id = pubs::arxiv_id_of(e).with_context(|| format!("{input} is not an arXiv preprint entry"))?;
            todo.push((id, Some(e.key.clone())));
        } else {
            match ident::detect(input) {
                Ok(Identifier::Arxiv(id)) => {
                    let key = lib.filter(None, &[]).into_iter()
                        .find(|e| pubs::arxiv_id_of(e).as_deref() == Some(&id))
                        .map(|e| e.key.clone());
                    todo.push((id, key));
                }
                _ => bail!("{input:?} is neither an arXiv id nor a library key"),
            }
        }
    }

    let fetcher = fetch::Fetcher::new()?;
    let mut updated = 0;
    for (i, (id, key)) in todo.iter().enumerate() {
        if i > 0 {
            println!();
        }
        let label = key.as_deref().map(|k| format!("{k} (arXiv:{id})")).unwrap_or(format!("arXiv:{id}"));
        let report = match pubs::find_published(&fetcher, id) {
            Ok(r) => r,
            Err(e) => {
                println!("{label}: {e:#}");
                continue;
            }
        };
        println!("{label}: {}", report.title.as_deref().unwrap_or("?"));
        match &report.published {
            None => {
                println!("  no published version found");
                if let Some(j) = &report.journal_ref {
                    println!("  arXiv journal reference (no DOI): {j}");
                }
            }
            Some(p) => {
                let conf = match p.confidence { Confidence::High => "high", Confidence::Medium => "medium" };
                println!("  published: {}{}", p.venue.as_deref().unwrap_or("(venue unknown)"),
                    p.year.as_deref().map(|y| format!(" ({y})")).unwrap_or_default());
                match &p.doi {
                    Some(d) => println!("  DOI:       {d}"),
                    None => println!("  DOI:       none found (many CS venues issue none)"),
                }
                if let Some(l) = p.link() {
                    println!("  link:      {l}");
                }
                println!("  found by:  {} — confidence {conf}",
                    p.sources.iter().map(|s| s.label()).collect::<Vec<_>>().join(", "));
                if let (Some(a), Some(b)) = (&report.title, &p.title)
                    && pubs::title_similarity(a, b) < 0.9 {
                        println!("  title:     {b}  (differs from preprint)");
                    }
                if let Some(j) = &report.journal_ref {
                    println!("  arXiv ref: {j}");
                }
            }
        }
        for a in &report.alternatives {
            println!("  also:      {} {} [{}]", a.link().unwrap_or_default(), a.venue.as_deref().unwrap_or(""),
                a.sources.iter().map(|s| s.label()).collect::<Vec<_>>().join(", "));
        }
        for n in &report.notes {
            println!("  note:      {n}");
        }

        if update && let (Some(key), Some(p)) = (key, &report.published) {
            let Some(doi) = &p.doi else {
                println!("  not updated: no DOI to fetch metadata from");
                continue;
            };
            if p.confidence != Confidence::High && !force {
                println!("  not updated: medium confidence; check the link, then rerun with --update --force");
                continue;
            }
            let old = lib.get(key).context("entry vanished")?.clone();
            let new = pubs::upgrade_entry(&old, fetcher.doi(doi)?, id);
            lib.replace(key, new)?;
            lib.save()?;
            updated += 1;
            println!("  updated {key} → {doi}");
        }
    }
    if update {
        eprintln!("{updated} entr{} updated", if updated == 1 { "y" } else { "ies" });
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
