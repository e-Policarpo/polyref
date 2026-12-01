//! Polyref desktop app (egui/eframe).
//!
//! Lookups run on one background worker thread (sequential, so Crossref's rate
//! limits are respected); the UI thread owns the library and saves after every change.
//! If the library file changes on disk (e.g. via the CLI) it is reloaded.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui::{self, Align, Color32, Key, Layout, RichText, Sense, TextEdit};
use egui_extras::{Column, TableBuilder};
use polyref::entry::Entry;
use polyref::fetch::Fetcher;
use polyref::library::{self, Library};
use polyref::resolve::{self, Resolved};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const ENTRY_KINDS: &[&str] = &[
    "article", "book", "inbook", "incollection", "inproceedings", "phdthesis",
    "mastersthesis", "techreport", "misc", "online", "unpublished",
];
/// Tag given to entries matched by a Crossref search rather than the file itself.
const REVIEW_TAG: &str = "to-verify";

mod cite_ui;
mod pick;

use cite_ui::CiteKind;
use polyref::cite::StyleInfo;
use polyref::pages;
use polyref::update;

fn main() -> eframe::Result {
    if std::env::args().any(|a| a == "--pick") {
        return pick::run();
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Polyref")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([800.0, 480.0])
            .with_drag_and_drop(true)
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/icon.png"))
                    .expect("bundled icon is a valid PNG"),
            ),
        ..Default::default()
    };
    eframe::run_native("Polyref", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

// ---------------------------------------------------------------------------

struct JobResult {
    input: String,
    result: Result<Resolved, String>,
}

#[derive(Clone, Copy, PartialEq)]
enum SortBy {
    Key,
    Year,
    Author,
    Title,
    Journal,
    Added,
}

#[derive(Clone, Copy, PartialEq)]
enum Level {
    Info,
    Warn,
    Error,
}

struct App {
    lib: Library,
    load_error: Option<String>,

    jobs: Sender<String>,
    results: Receiver<JobResult>,
    pending: usize,

    input: String,
    query: String,
    /// Selected tags; entries must carry all of them.
    tag_filter: BTreeSet<String>,
    sort: (SortBy, bool), // (column, ascending)

    checked: BTreeSet<String>,
    focused: Option<String>,
    /// Entry being edited: (original key, working copy, new-field name buffer).
    edit: Option<(String, Entry, String)>,
    new_tag: String,
    confirm_remove: bool,

    log: Vec<(Level, String)>,
    show_log: bool,
    last_disk_check: f64,

    catalog: Vec<StyleInfo>,
    style_filter: String,
    /// (automatic re-format on save?, result)
    pages_tx: Sender<(bool, Result<pages::Report, String>)>,
    pages_rx: Receiver<(bool, Result<pages::Report, String>)>,
    pages_busy: bool,
    /// Documents re-formatted whenever they are saved (while the app is open).
    /// Polled by a background thread, so it works while the window is hidden.
    pages_watch: Arc<Mutex<Vec<pages::SaveWatcher>>>,
    /// Held during any Pages run so manual and automatic runs never overlap.
    pages_lock: Arc<Mutex<()>>,
    /// An automatic re-format is running right now.
    pages_bg_busy: Arc<AtomicBool>,

    update: UpdateState,
    update_tx: Sender<UpdateMsg>,
    update_rx: Receiver<UpdateMsg>,
}

enum UpdateMsg {
    Available(update::Release),
    Progress(f32),
    Downloaded(PathBuf),
    Failed(String),
}

enum UpdateState {
    Idle,
    Offer(update::Release),
    Downloading(update::Release, f32),
    Failed(update::Release, String),
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_fallback_font(&cc.egui_ctx);

        let (job_tx, job_rx) = channel::<String>();
        let (res_tx, res_rx) = channel::<JobResult>();
        let ctx = cc.egui_ctx.clone();
        std::thread::spawn(move || {
            let fetcher = Fetcher::new();
            for input in job_rx {
                let result = match &fetcher {
                    Ok(f) => resolve::fetch_input(f, &input).map_err(|e| format!("{e:#}")),
                    Err(e) => Err(format!("cannot create HTTP client: {e:#}")),
                };
                if res_tx.send(JobResult { input, result }).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });

        let path = library::default_path();
        let (lib, load_error) = match Library::open(&path) {
            Ok(l) => (l, None),
            Err(e) => (Library::default(), Some(format!("{e:#}"))),
        };

        let (pages_tx, pages_rx) = channel();
        let pages_watch: Arc<Mutex<Vec<pages::SaveWatcher>>> = Default::default();
        let pages_lock: Arc<Mutex<()>> = Default::default();
        let pages_bg_busy: Arc<AtomicBool> = Default::default();
        {
            // Re-format on save. Re-reads the library from disk on every run so it
            // picks up new entries and the current citation style.
            let (watch, lock, busy, tx) = (pages_watch.clone(), pages_lock.clone(), pages_bg_busy.clone(), pages_tx.clone());
            let (ctx, lib_path) = (cc.egui_ctx.clone(), path.clone());
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_millis(500));
                let now = std::time::Instant::now();
                let mut watch_list = watch.lock().unwrap();
                if watch_list.is_empty() {
                    continue;
                }
                let idle = pages::user_is_idle();
                let saved: Vec<PathBuf> =
                    watch_list.iter_mut().filter_map(|w| w.due(now, idle).then(|| w.path.clone())).collect();
                drop(watch_list);
                for doc in saved {
                    if !watch.lock().unwrap().iter().any(|w| w.path == doc) {
                        continue; // stopped meanwhile
                    }
                    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    busy.store(true, Ordering::Relaxed);
                    ctx.request_repaint();
                    let r = Library::open(&lib_path).and_then(|lib| {
                        let opts = pages::Options { style_id: lib.style_id(), output: None, background: true };
                        pages::format_document(&lib, &doc, &opts)
                    });
                    busy.store(false, Ordering::Relaxed);
                    let _ = tx.send((true, r.map_err(|e| format!("{}: {e:#}", doc.display()))));
                    ctx.request_repaint();
                }
            });
        }

        // Startup update check. Offline or any error: silently carry on.
        let (update_tx, update_rx) = channel();
        if std::env::var_os("POLYREF_NO_UPDATE_CHECK").is_none() {
            let tx = update_tx.clone();
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || match update::check() {
                Ok(Some(rel)) if !update::is_skipped(&rel.version) => {
                    let _ = tx.send(UpdateMsg::Available(rel));
                    ctx.request_repaint();
                }
                Ok(_) => {}
                Err(e) => eprintln!("update check skipped: {e:#}"),
            });
        }

        Self {
            lib,
            load_error,
            jobs: job_tx,
            results: res_rx,
            pending: 0,
            input: String::new(),
            query: String::new(),
            tag_filter: BTreeSet::new(),
            sort: (SortBy::Added, false),
            checked: BTreeSet::new(),
            focused: None,
            edit: None,
            new_tag: String::new(),
            confirm_remove: false,
            log: Vec::new(),
            show_log: false,
            last_disk_check: 0.0,
            catalog: polyref::cite::catalog(),
            style_filter: String::new(),
            pages_tx,
            pages_rx,
            pages_busy: false,
            pages_watch,
            pages_lock,
            pages_bg_busy,
            update: UpdateState::Idle,
            update_tx,
            update_rx,
        }
    }

    fn drain_update(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.update_rx.try_recv() {
            let state = std::mem::replace(&mut self.update, UpdateState::Idle);
            self.update = match (msg, state) {
                (UpdateMsg::Available(rel), _) => UpdateState::Offer(rel),
                (UpdateMsg::Progress(p), UpdateState::Downloading(rel, _)) => UpdateState::Downloading(rel, p),
                (UpdateMsg::Downloaded(pkg), UpdateState::Downloading(rel, _)) => match update::launch_installer(&pkg) {
                    // Quit so Installer can replace the app.
                    Ok(()) => {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        UpdateState::Idle
                    }
                    Err(e) => UpdateState::Failed(rel, format!("{e:#}")),
                },
                (UpdateMsg::Failed(e), UpdateState::Downloading(rel, _)) => UpdateState::Failed(rel, e),
                (_, s) => s,
            };
        }
    }

    fn start_update(&mut self, ctx: &egui::Context, rel: update::Release) {
        let tx = self.update_tx.clone();
        let ctx = ctx.clone();
        let r = rel.clone();
        std::thread::spawn(move || {
            let mut last = 0.0f32;
            let res = update::download(&r, |p| {
                if p - last >= 0.01 {
                    last = p;
                    let _ = tx.send(UpdateMsg::Progress(p));
                    ctx.request_repaint();
                }
            });
            let _ = tx.send(match res {
                Ok(pkg) => UpdateMsg::Downloaded(pkg),
                Err(e) => UpdateMsg::Failed(format!("{e:#}")),
            });
            ctx.request_repaint();
        });
        self.update = UpdateState::Downloading(rel, 0.0);
    }

    fn update_dialog(&mut self, ctx: &egui::Context) {
        let rel = match &self.update {
            UpdateState::Idle => return,
            UpdateState::Offer(r) | UpdateState::Downloading(r, _) | UpdateState::Failed(r, _) => r.clone(),
        };
        enum Choice {
            Update,
            Later,
            Skip,
        }
        let mut choice = None;
        egui::Modal::new(egui::Id::unique("polyref-update")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading(format!("Polyref {} is available", rel.version));
            ui.label(format!("You have version {}.", update::CURRENT_VERSION));
            if !rel.notes.is_empty() {
                ui.add_space(6.0);
                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    ui.label(&rel.notes);
                });
            }
            ui.hyperlink_to("Release page", &rel.page);
            ui.add_space(8.0);
            match &self.update {
                UpdateState::Downloading(_, p) => {
                    ui.add(egui::ProgressBar::new(*p).show_percentage().text(format!("Downloading {}…", rel.asset_name)));
                }
                state => {
                    if let UpdateState::Failed(_, e) = state {
                        ui.label(RichText::new(format!("Update failed: {e}")).color(level_color(Level::Error)));
                    }
                    ui.weak("Updating downloads the installer and opens it; Polyref closes so it can be replaced. Your library is kept.");
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.button(RichText::new("Update").strong()).clicked() {
                            choice = Some(Choice::Update);
                        }
                        if ui.button("Keep current version").clicked() {
                            choice = Some(Choice::Later);
                        }
                        if ui.button("Skip this version").on_hover_text("Don't offer this version again").clicked() {
                            choice = Some(Choice::Skip);
                        }
                    });
                }
            }
        });
        match choice {
            Some(Choice::Update) => self.start_update(ctx, rel),
            Some(Choice::Later) => self.update = UpdateState::Idle,
            Some(Choice::Skip) => {
                if let Err(e) = update::skip(&rel.version) {
                    self.log(Level::Warn, format!("could not remember the skipped version: {e:#}"));
                }
                self.update = UpdateState::Idle;
            }
            None => {}
        }
    }

    fn log(&mut self, level: Level, msg: impl Into<String>) {
        self.log.push((level, msg.into()));
        if self.log.len() > 500 {
            self.log.drain(..100);
        }
    }

    fn queue(&mut self, input: String) {
        if self.jobs.send(input).is_ok() {
            self.pending += 1;
        }
    }

    fn queue_paths(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        for p in paths {
            if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")) {
                self.queue(p.display().to_string());
            } else {
                self.log(Level::Warn, format!("ignored {} (not a PDF)", p.display()));
            }
        }
    }

    /// Apply a change to the library and save. Reloads first if the file changed
    /// on disk, so edits made elsewhere are never overwritten.
    fn mutate(&mut self, f: impl FnOnce(&mut Library) -> anyhow::Result<()>) -> bool {
        if self.lib.changed_on_disk()
            && let Err(e) = self.lib.reload() {
                self.log(Level::Error, format!("reload failed: {e:#}"));
                return false;
            }
        let r = f(&mut self.lib).and_then(|_| self.lib.save());
        match r {
            Ok(()) => true,
            Err(e) => {
                self.log(Level::Error, format!("{e:#}"));
                false
            }
        }
    }

    fn drain_results(&mut self) {
        while let Ok(JobResult { input, result }) = self.results.try_recv() {
            self.pending = self.pending.saturating_sub(1);
            match result {
                Err(e) => self.log(Level::Error, format!("{input}: {e}")),
                Ok(r) => {
                    let mut entry = r.entry;
                    if let Some(note) = &r.note {
                        self.log(Level::Info, format!("{} → {note}", short_name(&input)));
                    }
                    if let Some(dup) = self.lib.find_duplicate(&entry) {
                        let k = dup.key.clone();
                        self.log(Level::Warn, format!("already in library as {k}"));
                        self.focused = Some(k);
                        continue;
                    }
                    entry.tags.extend(self.tag_filter.iter().cloned());
                    if r.needs_review {
                        entry.tags.insert(REVIEW_TAG.into());
                    }
                    let summary = entry.summary();
                    let mut key = String::new();
                    if self.mutate(|lib| {
                        key = lib.insert(entry);
                        Ok(())
                    }) {
                        self.log(Level::Info, format!("added {key}: {summary}"));
                        self.focused = Some(key);
                        self.edit = None;
                    }
                }
            }
        }
    }

    fn check_disk(&mut self, now: f64) {
        if now - self.last_disk_check < 2.0 {
            return;
        }
        self.last_disk_check = now;
        if self.lib.changed_on_disk() {
            match self.lib.reload() {
                Ok(()) => self.log(Level::Info, "library changed on disk; reloaded"),
                Err(e) => self.log(Level::Error, format!("reload failed: {e:#}")),
            }
        }
    }

    /// Indices into `lib.entries` of the rows to show, filtered and sorted.
    fn visible(&self) -> Vec<usize> {
        let q = self.query.trim();
        let tags: Vec<String> = self.tag_filter.iter().cloned().collect();
        let shown: BTreeSet<&str> = self
            .lib
            .filter((!q.is_empty()).then_some(q), &tags)
            .into_iter()
            .map(|e| e.key.as_str())
            .collect();
        let mut idx: Vec<usize> = (0..self.lib.entries.len())
            .filter(|&i| shown.contains(self.lib.entries[i].key.as_str()))
            .collect();
        let (col, asc) = self.sort;
        let es = &self.lib.entries;
        let text = |e: &Entry, f: &str| e.get(f).unwrap_or("").to_lowercase();
        idx.sort_by(|&a, &b| {
            let (a, b) = (&es[a], &es[b]);
            let o = match col {
                SortBy::Key => a.key.cmp(&b.key),
                SortBy::Year => text(a, "year").cmp(&text(b, "year")),
                SortBy::Author => a
                    .first_author_family()
                    .unwrap_or("")
                    .to_lowercase()
                    .cmp(&b.first_author_family().unwrap_or("").to_lowercase()),
                SortBy::Title => text(a, "title").cmp(&text(b, "title")),
                SortBy::Journal => venue(a).to_lowercase().cmp(&venue(b).to_lowercase()),
                SortBy::Added => a.added.cmp(&b.added),
            };
            if asc { o } else { o.reverse() }
        });
        idx
    }

    fn export(&mut self, keys: Vec<String>) {
        let bib = self.bibtex_for(&keys);
        let Some(path) = rfd::FileDialog::new()
            .set_title("Export BibTeX")
            .set_file_name("references.bib")
            .add_filter("BibTeX", &["bib"])
            .save_file()
        else {
            return;
        };
        match std::fs::write(&path, bib) {
            Ok(()) => self.log(Level::Info, format!("exported {} entries to {}", keys.len(), path.display())),
            Err(e) => self.log(Level::Error, format!("writing {}: {e}", path.display())),
        }
    }

    fn bibtex_for(&self, keys: &[String]) -> String {
        keys.iter()
            .filter_map(|k| self.lib.get(k))
            .map(Entry::to_bibtex)
            .collect::<Vec<_>>()
            .join("\n")
    }

    // ---- panels -----------------------------------------------------------

    fn copy_cite(&mut self, ctx: &egui::Context, keys: &[String], kind: CiteKind) {
        let what = match kind {
            CiteKind::Placeholder => "placeholder",
            CiteKind::Citation => "citation",
            CiteKind::Reference => "reference list",
        };
        match cite_ui::render(&self.lib, &self.lib.style_id(), keys, kind) {
            Ok((html, plain)) => {
                cite_ui::copy_rich(ctx, &html, &plain);
                self.log(Level::Info, format!("copied {what}: {}", plain.lines().next().unwrap_or("")));
            }
            Err(e) => self.log(Level::Error, format!("{e:#}")),
        }
    }

    /// Style picker, citation copy buttons and the Pages menu.
    fn cite_bar(&mut self, ui: &mut egui::Ui) {
        ui.label("Style");
        let current = self.lib.style_id();
        if let Some(id) = cite_ui::style_picker(ui, "main-style", &current, &mut self.style_filter, &self.catalog) {
            let name = polyref::cite::style_name(&id);
            if self.mutate(|lib| {
                lib.style = Some(id);
                Ok(())
            }) {
                self.log(Level::Info, format!("citation style: {name}"));
            }
            self.style_filter.clear();
        }
        let sel: Vec<String> = self.checked.iter().cloned().collect();
        let n = sel.len();
        if ui.add_enabled(n > 0, egui::Button::new(format!("Copy citation ({n})"))).clicked() {
            self.copy_cite(ui.ctx(), &sel, CiteKind::Citation);
        }
        if ui.add_enabled(n > 0, egui::Button::new(format!("Copy references ({n})"))).clicked() {
            self.copy_cite(ui.ctx(), &sel, CiteKind::Reference);
        }
        ui.separator();
        ui.menu_button("Pages ▾", |ui| {
            if ui
                .add_enabled(!self.pages_busy, egui::Button::new("Format Pages document…"))
                .on_hover_text("Makes “Name (formatted).pages”: {@key} → citations, {@bibliography} → reference list")
                .clicked()
            {
                ui.close();
                if let Some(doc) = rfd::FileDialog::new().set_title("Format Pages document").add_filter("Pages", &["pages"]).pick_file() {
                    self.start_pages_format(doc, false);
                }
            }
            if ui
                .add_enabled(!self.pages_busy, egui::Button::new("Re-format on save…"))
                .on_hover_text("Keeps “Name (formatted).pages” up to date: re-formats every time you save the document, while Polyref is open")
                .clicked()
            {
                ui.close();
                if let Some(doc) = rfd::FileDialog::new().set_title("Re-format on save").add_filter("Pages", &["pages"]).pick_file() {
                    let mut watch = self.pages_watch.lock().unwrap();
                    if watch.iter().any(|w| w.path == doc) {
                        drop(watch);
                        self.log(Level::Info, format!("already watching {}", short_name(&doc.to_string_lossy())));
                    } else {
                        watch.push(pages::SaveWatcher::new(&doc));
                        drop(watch);
                        self.log(Level::Info, format!("re-formatting {} on every save", short_name(&doc.to_string_lossy())));
                        self.start_pages_format(doc, true); // bring the copy up to date now
                    }
                }
            }
            let watched: Vec<PathBuf> = self.pages_watch.lock().unwrap().iter().map(|w| w.path.clone()).collect();
            if !watched.is_empty() {
                ui.separator();
                ui.label(RichText::new("RE-FORMATTING ON SAVE").small().weak());
                let mut stop = None;
                for path in &watched {
                    let name = short_name(&path.to_string_lossy());
                    if ui.button(format!("{name}  ✕")).on_hover_text(format!("Stop watching {}", path.display())).clicked() {
                        stop = Some(path.clone());
                    }
                }
                if let Some(p) = stop {
                    self.pages_watch.lock().unwrap().retain(|w| w.path != p);
                    self.log(Level::Info, format!("stopped watching {}", short_name(&p.to_string_lossy())));
                }
            }
            if ui.button("Install “Insert Citation” in Pages…").clicked() {
                ui.close();
                self.install_quick_action();
            }
            ui.separator();
            ui.weak("While writing, type {@key} (or {@a; @b}) for citations\nand {@bibliography} where the list goes.");
        });
        let n = self.pages_watch.lock().unwrap().len();
        if self.pages_busy || self.pages_bg_busy.load(Ordering::Relaxed) {
            ui.spinner();
            ui.label("formatting in Pages…");
        } else if n > 0 {
            ui.weak(format!("↻ re-formatting {n} document{} on save", if n == 1 { "" } else { "s" }));
        }
    }

    fn start_pages_format(&mut self, doc: PathBuf, background: bool) {
        let lib = self.lib.clone();
        let opts = pages::Options { style_id: lib.style_id(), output: None, background };
        let tx = self.pages_tx.clone();
        let lock = self.pages_lock.clone();
        self.pages_busy = true;
        if !background {
            self.log(Level::Info, format!("formatting {} with {} …", doc.display(), polyref::cite::style_name(&opts.style_id)));
        }
        std::thread::spawn(move || {
            let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            let r = pages::format_document(&lib, &doc, &opts).map_err(|e| format!("{e:#}"));
            let _ = tx.send((false, r));
        });
    }

    fn drain_pages(&mut self) {
        // `auto`: sent by the re-format-on-save thread; only problems open the log.
        while let Ok((auto, r)) = self.pages_rx.try_recv() {
            if !auto {
                self.pages_busy = false;
            }
            let mut problem = false;
            match r {
                Ok(rep) => {
                    self.log(
                        Level::Info,
                        format!("wrote {}: {} citations, {} references", rep.output.display(), rep.citations, rep.references),
                    );
                    if !rep.bibliography_placed {
                        self.log(Level::Warn, "no {@bibliography} placeholder found, so no reference list was inserted");
                    }
                    if !rep.missing.is_empty() {
                        problem = true;
                        self.log(Level::Warn, format!("not in library (left as placeholders): {}", rep.missing.join(", ")));
                    }
                }
                Err(e) => {
                    problem = true;
                    self.log(Level::Error, e);
                }
            }
            if !auto || problem {
                self.show_log = true;
            }
        }
    }

    fn install_quick_action(&mut self) {
        // Prefer the running app bundle; fall back to the installed one.
        let exe = std::env::current_exe().ok().filter(|p| p.to_string_lossy().contains(".app/"));
        let picker = exe.unwrap_or_else(|| PathBuf::from("/Applications/Polyref.app/Contents/MacOS/Polyref"));
        match pages::install_quick_action(&picker) {
            Ok(_) => {
                self.log(Level::Info, format!("installed. In Pages: Pages menu → Services → {}", pages::QUICK_ACTION_NAME));
                self.log(Level::Info, "Tip: give it a shortcut in System Settings → Keyboard → Keyboard Shortcuts → Services → Text");
            }
            Err(e) => self.log(Level::Error, format!("{e:#}")),
        }
        self.show_log = true;
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, visible: &[usize]) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let resp = ui.add(
                TextEdit::singleline(&mut self.input)
                    .hint_text("DOI, ISBN, arXiv id or URL  (several: separate with spaces)")
                    .desired_width(420.0),
            );
            let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if (ui.button("Add").clicked() || enter) && !self.input.trim().is_empty() {
                let inputs: Vec<String> = self
                    .input
                    .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                for i in inputs {
                    self.queue(i);
                }
                self.input.clear();
                resp.request_focus();
            }
            if ui.button("Add PDFs…").clicked()
                && let Some(files) = rfd::FileDialog::new()
                    .set_title("Add PDFs")
                    .add_filter("PDF", &["pdf"])
                    .pick_files()
                {
                    self.queue_paths(files);
                }
            if self.pending > 0 {
                ui.spinner();
                ui.label(format!("looking up {}…", self.pending));
            }
            if !self.tag_filter.is_empty() {
                let list = self.tag_filter.iter().map(|t| format!("“{t}”")).collect::<Vec<_>>().join(", ");
                let s = if self.tag_filter.len() == 1 { "" } else { "s" };
                ui.weak(format!("new entries get tag{s} {list}"));
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add(
                TextEdit::singleline(&mut self.query)
                    .hint_text("🔍 Filter by author, title, journal, year, key")
                    .desired_width(420.0),
            );
            if !self.query.is_empty() && ui.small_button("✕").clicked() {
                self.query.clear();
            }
            ui.separator();
            let shown_keys: Vec<String> = visible.iter().map(|&i| self.lib.entries[i].key.clone()).collect();
            if ui.button("Select shown").clicked() {
                self.checked.extend(shown_keys.iter().cloned());
            }
            if ui.add_enabled(!self.checked.is_empty(), egui::Button::new("Select none")).clicked() {
                self.checked.clear();
            }
            ui.separator();
            let n = self.checked.len();
            let sel: Vec<String> = self.checked.iter().cloned().collect();
            if ui
                .add_enabled(n > 0, egui::Button::new(format!("Export selected ({n})…")))
                .clicked()
            {
                self.export(sel.clone());
            }
            if ui
                .add_enabled(n > 0, egui::Button::new(format!("Copy BibTeX ({n})")))
                .clicked()
            {
                ui.ctx().copy_text(self.bibtex_for(&sel));
                self.log(Level::Info, format!("copied {n} BibTeX entries"));
            }
            if ui
                .add_enabled(!shown_keys.is_empty(), egui::Button::new(format!("Export shown ({})…", shown_keys.len())))
                .clicked()
            {
                self.export(shown_keys);
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| self.cite_bar(ui));
        ui.add_space(6.0);
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.heading("Library");
        ui.add_space(4.0);
        let total = self.lib.entries.len();
        if ui
            .selectable_label(self.tag_filter.is_empty(), format!("All references  ({total})"))
            .clicked()
        {
            self.tag_filter.clear();
        }
        // Counts are narrowed to the current selection: with A picked, B shows
        // how many entries are in both, i.e. what you get by adding B.
        let selected: Vec<String> = self.tag_filter.iter().cloned().collect();
        let tags = self.lib.tag_counts_within(&selected);
        if !tags.is_empty() {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("TAGS").small().weak())
                    .on_hover_text("Click several tags to show only references that have all of them");
                if !self.tag_filter.is_empty() {
                    let n = self.tag_filter.len();
                    if ui.small_button(format!("clear ({n})")).clicked() {
                        self.tag_filter.clear();
                    }
                }
            });
            egui::ScrollArea::vertical().id_salt("tags").show(ui, |ui| {
                for (t, n) in tags {
                    let on = self.tag_filter.contains(&t);
                    let mut label = RichText::new(format!("{t}  ({n})"));
                    if n == 0 && !on {
                        label = label.weak();
                    }
                    if ui
                        .selectable_label(on, label)
                        .on_hover_text(if on { "Click to remove from filter" } else { "Click to add to filter (AND)" })
                        .clicked()
                    {
                        if on {
                            self.tag_filter.remove(&t);
                        } else {
                            self.tag_filter.insert(t);
                        }
                    }
                }
            });
        }
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.add_space(6.0);
            let p = self.lib.path().to_path_buf();
            if ui.small_button("Show library file").clicked() {
                reveal(&p);
            }
            ui.label(RichText::new(p.display().to_string()).small().weak())
                .on_hover_text("Set POLYREF_LIBRARY to use a different file");
        });
    }

    fn table(&mut self, ui: &mut egui::Ui, visible: &[usize]) {
        if self.lib.entries.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new("Empty library.\n\nType a DOI, ISBN or arXiv id above,\nor drop PDFs onto this window.")
                        .size(16.0)
                        .weak(),
                );
            });
            return;
        }
        let row_h = 22.0;
        let header = |ui: &mut egui::Ui, label: &str, col: SortBy, sort: &mut (SortBy, bool)| {
            let arrow = if sort.0 == col { if sort.1 { " ▲" } else { " ▼" } } else { "" };
            if ui
                .add(egui::Label::new(RichText::new(format!("{label}{arrow}")).strong()).sense(Sense::click()))
                .clicked()
            {
                *sort = if sort.0 == col { (col, !sort.1) } else { (col, col != SortBy::Year && col != SortBy::Added) };
            }
        };

        let mut clicked_row: Option<(String, bool)> = None;
        let mut double_clicked: Option<String> = None;
        let lib = &self.lib;
        let checked = &mut self.checked;
        let focused = &self.focused;
        let sort = &mut self.sort;

        TableBuilder::new(ui)
            .striped(true)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::exact(22.0))
            .column(Column::initial(150.0).at_least(60.0).clip(true))
            .column(Column::initial(44.0).at_least(40.0))
            .column(Column::initial(140.0).at_least(60.0).clip(true))
            .column(Column::initial(170.0).at_least(60.0).clip(true))
            .column(Column::remainder().at_least(120.0).clip(true))
            .column(Column::exact(22.0))
            .header(row_h, |mut h| {
                h.col(|_| {});
                h.col(|ui| header(ui, "Key", SortBy::Key, sort));
                h.col(|ui| header(ui, "Year", SortBy::Year, sort));
                h.col(|ui| header(ui, "Author", SortBy::Author, sort));
                h.col(|ui| header(ui, "Journal / publisher", SortBy::Journal, sort));
                h.col(|ui| header(ui, "Title", SortBy::Title, sort));
                h.col(|ui| {
                    ui.label("📄").on_hover_text("Has an attached PDF");
                });
            })
            .body(|body| {
                body.rows(row_h, visible.len(), |mut row| {
                    let e = &lib.entries[visible[row.index()]];
                    row.set_selected(focused.as_deref() == Some(e.key.as_str()));
                    row.col(|ui| {
                        let mut on = checked.contains(&e.key);
                        if ui.checkbox(&mut on, "").changed() {
                            if on {
                                checked.insert(e.key.clone());
                            } else {
                                checked.remove(&e.key);
                            }
                        }
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(&e.key).monospace());
                    });
                    row.col(|ui| {
                        ui.label(e.get("year").unwrap_or(""));
                    });
                    row.col(|ui| {
                        let more = e.get("author").is_some_and(|a| a.contains(" and "));
                        ui.label(format!(
                            "{}{}",
                            e.first_author_family().unwrap_or(""),
                            if more { " et al." } else { "" }
                        ));
                    });
                    row.col(|ui| {
                        ui.label(venue(e));
                    });
                    row.col(|ui| {
                        ui.label(e.get("title").unwrap_or("(untitled)"));
                    });
                    row.col(|ui| {
                        if e.file.is_some() {
                            ui.label("📄");
                        }
                    });
                    let r = row.response();
                    if r.double_clicked() {
                        double_clicked = Some(e.key.clone());
                    } else if r.clicked() {
                        let toggle = r.ctx.input(|i| i.modifiers.command);
                        clicked_row = Some((e.key.clone(), toggle));
                    }
                });
            });

        if let Some((key, toggle)) = clicked_row {
            if toggle
                && !self.checked.remove(&key) {
                    self.checked.insert(key.clone());
                }
            if self.focused.as_deref() != Some(key.as_str()) {
                self.edit = None;
                self.confirm_remove = false;
            }
            self.focused = Some(key);
        }
        if let Some(key) = double_clicked {
            match self.lib.get(&key).and_then(|e| e.file.clone()) {
                Some(f) => open_path(&f),
                None => self.log(Level::Warn, format!("{key} has no attached PDF")),
            }
        }
    }

    fn details(&mut self, ui: &mut egui::Ui) {
        let Some(key) = self.focused.clone() else {
            ui.add_space(20.0);
            ui.weak("Select a reference to see its details.");
            return;
        };
        let Some(entry) = self.lib.get(&key).cloned() else {
            self.focused = None;
            return;
        };

        if self.edit.as_ref().is_some_and(|(k, _, _)| k == &key) {
            self.edit_form(ui);
            return;
        }

        egui::ScrollArea::vertical().id_salt("details").show(ui, |ui| {
            ui.add_space(6.0);
            ui.label(RichText::new(entry.get("title").unwrap_or("(untitled)")).size(17.0).strong());
            ui.add_space(4.0);
            if let Some(a) = entry.get("author").or_else(|| entry.get("editor")) {
                ui.label(display_authors(a, 12));
            }
            let mut line = vec![venue(&entry)];
            for f in ["volume", "pages", "year"] {
                if let Some(v) = entry.get(f) {
                    line.push(match f {
                        "volume" => format!("vol. {v}"),
                        "pages" => format!("p. {}", v.replace("--", "–")),
                        _ => format!("({v})"),
                    });
                }
            }
            ui.weak(line.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "));
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("@{}", entry.kind)).monospace().weak());
                if ui.link(RichText::new(&entry.key).monospace()).on_hover_text("Copy key").clicked() {
                    ui.ctx().copy_text(entry.key.clone());
                }
            });
            if let Some(doi) = entry.get("doi") {
                ui.hyperlink_to(format!("doi:{doi}"), format!("https://doi.org/{doi}"));
            }
            if let Some(url) = entry.get("url") {
                ui.hyperlink_to(short_url(url), url);
            }
            if let Some(isbn) = entry.get("isbn") {
                ui.label(format!("ISBN {isbn}"));
            }

            ui.add_space(10.0);
            ui.separator();
            ui.label(RichText::new("TAGS").small().weak());
            ui.horizontal_wrapped(|ui| {
                let mut remove: Option<String> = None;
                for t in &entry.tags {
                    if ui.button(format!("{t}  ✕")).on_hover_text("Remove tag").clicked() {
                        remove = Some(t.clone());
                    }
                }
                let resp = ui.add(TextEdit::singleline(&mut self.new_tag).hint_text("new tag").desired_width(100.0));
                let add = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if (ui.small_button("+").clicked() || add) && !self.new_tag.trim().is_empty() {
                    let t = self.new_tag.trim().to_string();
                    self.new_tag.clear();
                    let k = key.clone();
                    self.mutate(|lib| {
                        lib.get_mut(&k).map(|e| e.tags.insert(t));
                        Ok(())
                    });
                }
                if let Some(t) = remove {
                    let k = key.clone();
                    self.mutate(|lib| {
                        lib.get_mut(&k).map(|e| e.tags.remove(&t));
                        Ok(())
                    });
                }
            });

            ui.add_space(6.0);
            ui.label(RichText::new("PDF").small().weak());
            ui.horizontal_wrapped(|ui| {
                if let Some(f) = &entry.file {
                    let exists = f.exists();
                    let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let text = if exists { RichText::new(name) } else { RichText::new(format!("{name} (missing)")).color(Color32::from_rgb(200, 80, 60)) };
                    ui.label(text).on_hover_text(f.display().to_string());
                    if ui.add_enabled(exists, egui::Button::new("Open")).clicked() {
                        open_path(f);
                    }
                    if ui.add_enabled(exists, egui::Button::new("Show in Finder")).clicked() {
                        reveal(f);
                    }
                }
                let label = if entry.file.is_some() { "Change…" } else { "Attach…" };
                if ui.button(label).clicked()
                    && let Some(p) = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).pick_file() {
                        let k = key.clone();
                        self.mutate(|lib| {
                            if let Some(e) = lib.get_mut(&k) {
                                e.file = Some(p.canonicalize().unwrap_or(p));
                            }
                            Ok(())
                        });
                    }
                if entry.file.is_some() && ui.button("Detach").clicked() {
                    let k = key.clone();
                    self.mutate(|lib| {
                        if let Some(e) = lib.get_mut(&k) {
                            e.file = None;
                        }
                        Ok(())
                    });
                }
            });

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button("✏ Edit").clicked() {
                    self.edit = Some((key.clone(), entry.clone(), String::new()));
                }
                if ui.button("Copy BibTeX").clicked() {
                    ui.ctx().copy_text(entry.to_bibtex());
                    self.log(Level::Info, format!("copied {key}"));
                }
                ui.menu_button("Cite ▾", |ui| {
                    let keys = vec![key.clone()];
                    if ui.button("Copy citation").clicked() {
                        self.copy_cite(ui.ctx(), &keys, CiteKind::Citation);
                    }
                    if ui.button("Copy reference").clicked() {
                        self.copy_cite(ui.ctx(), &keys, CiteKind::Reference);
                    }
                    if ui.button(format!("Copy {{@{key}}}")).on_hover_text("Placeholder for “Format Pages document”").clicked() {
                        self.copy_cite(ui.ctx(), &keys, CiteKind::Placeholder);
                    }
                });
                if !self.confirm_remove {
                    if ui.button("Remove…").clicked() {
                        self.confirm_remove = true;
                    }
                } else {
                    ui.label(RichText::new("Remove?").color(Color32::from_rgb(200, 80, 60)));
                    if ui.button("Yes, remove").clicked() {
                        let k = key.clone();
                        if self.mutate(|lib| {
                            lib.remove(&k);
                            Ok(())
                        }) {
                            self.log(Level::Info, format!("removed {k}"));
                            self.checked.remove(&k);
                            self.focused = None;
                        }
                        self.confirm_remove = false;
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm_remove = false;
                    }
                }
            });

            ui.add_space(10.0);
            egui::CollapsingHeader::new("BibTeX").default_open(true).show(ui, |ui| {
                let mut bib = entry.to_bibtex();
                ui.add(
                    TextEdit::multiline(&mut bib)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(f32::INFINITY)
                        .interactive(true)
                        .desired_rows(8),
                );
            });
            ui.weak(format!("Added {}", entry.added));
        });
    }

    fn edit_form(&mut self, ui: &mut egui::Ui) {
        let mut save = false;
        let mut cancel = false;
        let Some((_, draft, new_field)) = self.edit.as_mut() else { return };

        egui::ScrollArea::vertical().id_salt("edit").show(ui, |ui| {
            ui.add_space(6.0);
            ui.heading("Edit reference");
            ui.add_space(6.0);
            egui::Grid::new("edit-grid").num_columns(3).spacing([8.0, 6.0]).show(ui, |ui| {
                ui.label("key");
                ui.add(TextEdit::singleline(&mut draft.key).font(egui::TextStyle::Monospace).desired_width(f32::INFINITY));
                ui.end_row();

                ui.label("type");
                egui::ComboBox::from_id_salt("kind")
                    .selected_text(draft.kind.as_str())
                    .show_ui(ui, |ui| {
                        for k in ENTRY_KINDS {
                            ui.selectable_value(&mut draft.kind, k.to_string(), *k);
                        }
                    });
                ui.end_row();

                let mut delete: Option<String> = None;
                for (name, value) in draft.fields.iter_mut() {
                    ui.label(name.as_str());
                    let multiline = matches!(name.as_str(), "author" | "editor" | "title" | "abstract" | "note");
                    let te = if multiline {
                        TextEdit::multiline(value).desired_rows(2)
                    } else {
                        TextEdit::singleline(value)
                    };
                    ui.add(te.desired_width(f32::INFINITY));
                    if ui.small_button("✕").on_hover_text("Delete field").clicked() {
                        delete = Some(name.clone());
                    }
                    ui.end_row();
                }
                if let Some(d) = delete {
                    draft.fields.remove(&d);
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add(TextEdit::singleline(new_field).hint_text("field name, e.g. note").desired_width(160.0));
                let name = new_field.trim().to_lowercase();
                if ui.add_enabled(!name.is_empty(), egui::Button::new("Add field")).clicked() {
                    draft.fields.entry(name).or_default();
                    new_field.clear();
                }
            });
            ui.add_space(6.0);
            ui.weak("Names: “Last, First and Last, First”. Values are plain text; TeX special characters are escaped on export.");
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    save = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
                if ui.button("Suggest key").on_hover_text("Generate key from author, year and title").clicked() {
                    draft.key = draft.suggested_key();
                }
            });
        });

        if cancel {
            self.edit = None;
        } else if save {
            let (old, mut draft, _) = self.edit.take().unwrap();
            draft.key = draft.key.trim().to_string();
            draft.fields.retain(|_, v| !v.trim().is_empty());
            let new_key = draft.key.clone();
            let backup = (old.clone(), draft.clone(), String::new());
            if self.mutate(|lib| lib.replace(&old, draft)) {
                if old != new_key && self.checked.remove(&old) {
                    self.checked.insert(new_key.clone());
                }
                self.focused = Some(new_key.clone());
                self.log(Level::Info, format!("saved {new_key}"));
            } else {
                self.edit = Some(backup); // keep the form open so nothing is lost
            }
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(3.0);
        ui.horizontal(|ui| {
            let toggle = if self.show_log { "▼ Log" } else { "▶ Log" };
            if ui.small_button(toggle).clicked() {
                self.show_log = !self.show_log;
            }
            if let Some((level, msg)) = self.log.last() {
                ui.label(RichText::new(msg).color(level_color(*level)));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.weak(format!("{} references", self.lib.entries.len()));
            });
        });
        if self.show_log {
            egui::ScrollArea::vertical()
                .id_salt("log")
                .max_height(160.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for (level, msg) in &self.log {
                        ui.label(RichText::new(msg).monospace().color(level_color(*level)));
                    }
                });
        }
        ui.add_space(3.0);
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if let Some(e) = self.load_error.take() {
            self.log(Level::Error, format!("could not open library: {e}"));
        }
        self.drain_results();
        self.drain_pages();
        self.drain_update(&ctx);
        self.check_disk(ctx.input(|i| i.time));
        ctx.request_repaint_after(Duration::from_secs(2));

        // Drag and drop.
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if !dropped.is_empty() {
            self.queue_paths(dropped);
        }
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());

        let visible = self.visible();

        egui::Panel::top("toolbar").show(ui, |ui| self.toolbar(ui, &visible));
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::Panel::left("sidebar").default_size(190.0).show(ui, |ui| self.sidebar(ui));
        egui::Panel::right("details").default_size(420.0).min_size(300.0).show(ui, |ui| self.details(ui));
        egui::CentralPanel::default_margins().show(ui, |ui| self.table(ui, &visible));

        self.update_dialog(&ctx);

        if hovering {
            let rect = ctx.content_rect();
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("polyref-drop-overlay")));
            painter.rect_filled(rect, 0.0, Color32::from_black_alpha(160));
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Drop PDFs to add them",
                egui::FontId::proportional(24.0),
                Color32::WHITE,
            );
        }
    }
}

// ---------------------------------------------------------------------------

fn venue(e: &Entry) -> String {
    ["journal", "booktitle", "publisher", "school", "institution", "howpublished"]
        .iter()
        .find_map(|f| e.get(f))
        .unwrap_or("")
        .to_string()
}

/// "Last, First and Last, First" → "First Last, First Last, … and N more".
fn display_authors(names: &str, max: usize) -> String {
    let all: Vec<String> = names
        .split(" and ")
        .map(|n| {
            let n = n.trim().trim_matches(['{', '}']);
            match n.split_once(", ") {
                Some((last, first)) => format!("{first} {last}"),
                None => n.to_string(),
            }
        })
        .collect();
    if all.len() > max {
        format!("{} … and {} more", all[..max].join(", "), all.len() - max)
    } else {
        all.join(", ")
    }
}

fn short_name(input: &str) -> String {
    Path::new(input)
        .file_name()
        .filter(|_| input.contains('/'))
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| input.to_string())
}

fn short_url(url: &str) -> String {
    let u = url.trim_start_matches("https://").trim_start_matches("http://");
    if u.chars().count() > 48 { format!("{}…", u.chars().take(47).collect::<String>()) } else { u.to_string() }
}

fn level_color(l: Level) -> Color32 {
    match l {
        Level::Info => Color32::GRAY,
        Level::Warn => Color32::from_rgb(210, 160, 40),
        Level::Error => Color32::from_rgb(220, 90, 70),
    }
}

fn open_path(p: &Path) {
    let _ = std::process::Command::new(opener()).arg(p).spawn();
}

fn reveal(p: &Path) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg("-R").arg(p).spawn();
    #[cfg(not(target_os = "macos"))]
    if let Some(dir) = p.parent() {
        open_path(dir);
    }
}

fn opener() -> &'static str {
    if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(target_os = "windows") {
        "explorer"
    } else {
        "xdg-open"
    }
}

/// egui's bundled fonts lack Greek/Cyrillic/CJK and many math symbols that show
/// up in paper titles; add a system font as fallback when available.
fn install_fallback_font(ctx: &egui::Context) {
    let candidates = [
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        "/Library/Fonts/Arial Unicode.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "C:\\Windows\\Fonts\\seguisym.ttf",
    ];
    let Some(bytes) = candidates.iter().find_map(|p| std::fs::read(p).ok()) else { return };
    let mut fonts = egui::FontDefinitions::default();
    fonts
        .font_data
        .insert("unicode-fallback".into(), egui::FontData::from_owned(bytes).into());
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.entry(family).or_default().push("unicode-fallback".into());
    }
    ctx.set_fonts(fonts);
}
