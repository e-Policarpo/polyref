//! `Polyref --pick`: a small always-on-top window used by the Pages Quick Action.
//! The chosen placeholder/citation/reference is printed to stdout (the Quick Action
//! inserts it at the cursor), then the window closes. Esc cancels (prints nothing).

use crate::cite_ui::{self, CiteKind};
use eframe::egui::{self, Key, RichText};
use polyref::cite::{self, StyleInfo};
use polyref::library::{self, Library};
use std::collections::BTreeSet;
use std::io::Write;

pub fn run() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Polyref – Insert Citation")
            .with_inner_size([620.0, 460.0])
            .with_always_on_top()
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/icon.png"))
                    .expect("bundled icon is a valid PNG"),
            ),
        ..Default::default()
    };
    eframe::run_native("Polyref Picker", options, Box::new(|_| Ok(Box::new(Picker::new()))))
}

#[derive(PartialEq, Clone, Copy)]
enum Mode {
    Placeholder,
    Citation,
    Reference,
}

struct Picker {
    lib: Library,
    catalog: Vec<StyleInfo>,
    style: String,
    style_filter: String,
    query: String,
    checked: BTreeSet<String>,
    cursor: usize,
    mode: Mode,
    /// (style id, its citations need the whole document), cached per style.
    whole_doc: Option<(String, bool)>,
    error: Option<String>,
    first_frame: bool,
}

impl Picker {
    fn new() -> Self {
        let lib = Library::open(&library::default_path()).unwrap_or_default();
        let style = lib.style_id();
        Self {
            lib,
            catalog: cite::catalog(),
            style,
            style_filter: String::new(),
            query: String::new(),
            checked: BTreeSet::new(),
            cursor: 0,
            mode: Mode::Placeholder,
            whole_doc: None,
            error: None,
            first_frame: true,
        }
    }

    fn finish(&mut self, ctx: &egui::Context, keys: Vec<String>) {
        let kind = match self.mode {
            Mode::Placeholder => CiteKind::Placeholder,
            Mode::Citation => CiteKind::Citation,
            Mode::Reference => CiteKind::Reference,
        };
        match cite_ui::render(&self.lib, &self.style, &keys, kind) {
            Ok((_, plain)) => {
                let mut out = std::io::stdout();
                let _ = out.write_all(plain.as_bytes());
                let _ = out.flush();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }
}

impl eframe::App for Picker {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.first_frame {
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            self.first_frame = false;
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        let q = self.query.trim().to_string();
        let visible: Vec<(String, String)> = self
            .lib
            .filter((!q.is_empty()).then_some(q.as_str()), &[])
            .into_iter()
            .map(|e| (e.key.clone(), e.summary()))
            .collect();
        if self.cursor >= visible.len() {
            self.cursor = visible.len().saturating_sub(1);
        }
        let (down, up, enter) = ctx.input(|i| (i.key_pressed(Key::ArrowDown), i.key_pressed(Key::ArrowUp), i.key_pressed(Key::Enter)));
        if down && self.cursor + 1 < visible.len() {
            self.cursor += 1;
        }
        if up && self.cursor > 0 {
            self.cursor -= 1;
        }

        // Numbered styles ([1], ¹) can only number citations when the whole document is
        // formatted, so a citation inserted on its own would always read [1].
        if self.whole_doc.as_ref().is_none_or(|(id, _)| *id != self.style) {
            let numbered = cite::load_style(&self.style).is_ok_and(|s| cite::citations_need_whole_document(&s));
            self.whole_doc = Some((self.style.clone(), numbered));
        }
        let numbered = self.whole_doc.as_ref().is_some_and(|(_, n)| *n);
        if numbered && self.mode == Mode::Citation {
            self.mode = Mode::Placeholder;
        }

        egui::CentralPanel::default_margins().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.radio_value(&mut self.mode, Mode::Placeholder, "Placeholder {@key}")
                    .on_hover_text("For “Format Document”: becomes the citation, numbered in order, when the document is formatted");
                let citation = ui
                    .add_enabled(!numbered, egui::RadioButton::new(self.mode == Mode::Citation, "Citation"))
                    .on_hover_text("Inserts the formatted citation now (author–year styles)")
                    .on_disabled_hover_text(
                        "Not available for numbered styles: a citation inserted on its own would always be number 1. \
                         Use a placeholder; numbers are assigned when the document is formatted.",
                    );
                if citation.clicked() {
                    self.mode = Mode::Citation;
                }
                ui.radio_value(&mut self.mode, Mode::Reference, "Full reference");
            });
            ui.horizontal(|ui| {
                ui.label("Style");
                if let Some(s) = cite_ui::style_picker(ui, "pick-style", &self.style, &mut self.style_filter, &self.catalog) {
                    self.style = s;
                }
                if numbered {
                    ui.weak("numbered style: use placeholders");
                }
            });
            ui.add_space(4.0);
            let search = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .hint_text("Search author, title, year, key…  (↑↓ to move, Space to tick, Enter to insert)")
                    .desired_width(f32::INFINITY),
            );
            if !search.has_focus() && !ctx.memory(|m| m.focused().is_some()) {
                search.request_focus();
            }
            // ⌘Space ticks the highlighted row (plain Space keeps typing into the search box).
            let space = ctx.input(|i| i.modifiers.command && i.key_pressed(Key::Space));
            if space
                && let Some((k, _)) = visible.get(self.cursor)
                    && !self.checked.remove(k) {
                        self.checked.insert(k.clone());
                    }
            ui.add_space(4.0);
            egui::ScrollArea::vertical().max_height(ui.available_height() - 60.0).show(ui, |ui| {
                for (i, (key, summary)) in visible.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let mut on = self.checked.contains(key);
                        if ui.checkbox(&mut on, "").changed() {
                            if on { self.checked.insert(key.clone()); } else { self.checked.remove(key); }
                        }
                        let r = ui.selectable_label(i == self.cursor, format!("{key}   {summary}"));
                        if i == self.cursor {
                            r.scroll_to_me(None);
                        }
                        if r.clicked() {
                            self.cursor = i;
                        }
                        if r.double_clicked() {
                            let keys = vec![key.clone()];
                            self.finish(&ctx, keys);
                        }
                    });
                }
                if visible.is_empty() {
                    ui.weak("No matching references.");
                }
            });
            ui.separator();
            if let Some(e) = &self.error {
                ui.label(RichText::new(e).color(egui::Color32::from_rgb(220, 90, 70)));
            }
            ui.horizontal(|ui| {
                let keys: Vec<String> = if self.checked.is_empty() {
                    visible.get(self.cursor).map(|(k, _)| vec![k.clone()]).unwrap_or_default()
                } else {
                    self.checked.iter().cloned().collect()
                };
                let label = if self.checked.is_empty() { "Insert".to_string() } else { format!("Insert {} references", keys.len()) };
                if (ui.add_enabled(!keys.is_empty(), egui::Button::new(label)).clicked() || enter) && !keys.is_empty() {
                    self.finish(&ctx, keys);
                }
                if ui.button("Cancel").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                ui.weak("⌘Space ticks the highlighted row");
            });
        });
    }
}
