//! Manual end-to-end check of the Pages bridge (opens Pages!).
//! cargo run --example pages_smoke -- <library.json> <doc.pages> [style]
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let lib = polyref::library::Library::open(std::path::Path::new(&a[1]))?;
    let style = a.get(3).cloned().unwrap_or_else(|| lib.style_id());
    let r = polyref::pages::format_document(&lib, std::path::Path::new(&a[2]), &polyref::pages::Options { style_id: style, output: None, background: false })?;
    println!("{r:#?}");
    Ok(())
}
