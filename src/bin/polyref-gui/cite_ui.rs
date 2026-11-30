//! Citation-style picker and rich clipboard helpers shared by the main window
//! and the Pages picker.

use eframe::egui::{self, RichText};
use polyref::cite::{self, Group, Rich, StyleInfo};
use polyref::library::Library;

/// Searchable style chooser. Returns the newly chosen style id, if any.
pub fn style_picker(ui: &mut egui::Ui, id_salt: &str, current: &str, filter: &mut String, catalog: &[StyleInfo]) -> Option<String> {
    let current_name = catalog
        .iter()
        .find(|s| s.id == current)
        .map(|s| s.name.clone())
        .unwrap_or_else(|| current.to_string());
    let mut chosen = None;
    egui::ComboBox::from_id_salt(id_salt)
        .selected_text(current_name)
        .width(260.0)
        .height(420.0)
        .show_ui(ui, |ui| {
            ui.add(egui::TextEdit::singleline(filter).hint_text("Search journals and styles…").desired_width(f32::INFINITY))
                .request_focus();
            let q = filter.to_lowercase();
            let mut last_group: Option<Group> = None;
            let mut shown = 0;
            for s in catalog {
                if !q.is_empty() && !s.name.to_lowercase().contains(&q) && !s.id.to_lowercase().contains(&q) {
                    continue;
                }
                if last_group.as_ref() != Some(&s.group) {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(match s.group {
                            Group::Journal => "JOURNALS",
                            Group::BuiltIn => "STYLES",
                            Group::Bundled => "MORE STYLES",
                            Group::User => "YOUR STYLES",
                        })
                        .small()
                        .weak(),
                    );
                    last_group = Some(s.group.clone());
                }
                let r = ui.selectable_label(s.id == current, &s.name);
                let r = match &s.parent {
                    Some(p) => r.on_hover_text(format!("uses the {} style", cite::style_name(p))),
                    None => r.on_hover_text(&s.id),
                };
                if r.clicked() {
                    chosen = Some(s.id.clone());
                }
                shown += 1;
                if shown >= 400 {
                    ui.weak("… refine the search to see more");
                    break;
                }
            }
        });
    chosen
}

/// Put rich text (HTML, with a plain-text fallback) on the clipboard, so pasting
/// into Pages keeps italics and bold.
pub fn copy_rich(ctx: &egui::Context, html: &str, plain: &str) {
    let ok = arboard::Clipboard::new()
        .and_then(|mut c| c.set_html(html, Some(plain)))
        .is_ok();
    if !ok {
        ctx.copy_text(plain.to_string());
    }
}

pub enum CiteKind {
    Placeholder,
    Citation,
    Reference,
}

/// Text for `keys` in the given kind and style: (html, plain).
pub fn render(lib: &Library, style: &str, keys: &[String], kind: CiteKind) -> anyhow::Result<(String, String)> {
    match kind {
        CiteKind::Placeholder => {
            let t = format!("{{{}}}", keys.iter().map(|k| format!("@{k}")).collect::<Vec<_>>().join("; "));
            Ok((t.clone(), t))
        }
        CiteKind::Citation => {
            let out = cite::cite_keys(lib, style, keys)?;
            let r: Rich = out.citations.into_iter().next().unwrap_or_default();
            let plain = cite::plain(&cite::unicode_superscripts(&r));
            Ok((cite::html(&r).trim_start_matches('\u{a0}').to_string(), plain.trim_start_matches('\u{a0}').to_string()))
        }
        CiteKind::Reference => {
            let out = cite::cite_keys(lib, style, keys)?;
            let html = out.bibliography.iter().map(|(_, r)| format!("<p>{}</p>", cite::html(r))).collect::<String>();
            let plain = out.bibliography.iter().map(|(_, r)| cite::plain(r)).collect::<Vec<_>>().join("\n");
            Ok((html, plain))
        }
    }
}
