//! Embed every CSL file in assets/styles/ (fetched by scripts/update-styles.py).
use std::{env, fs, path::Path};

fn main() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/styles");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut files: Vec<_> = fs::read_dir(&dir)
        .map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default();
    files.retain(|p| p.extension().is_some_and(|e| e == "csl"));
    files.sort();
    let mut out = String::from("pub static BUNDLED_STYLES: &[(&str, &str)] = &[\n");
    for p in files {
        let id = p.file_stem().unwrap().to_string_lossy();
        out.push_str(&format!("    ({id:?}, include_str!({:?})),\n", p.display().to_string()));
    }
    out.push_str("];\n");
    fs::write(Path::new(&env::var("OUT_DIR").unwrap()).join("bundled_styles.rs"), out).unwrap();
}
