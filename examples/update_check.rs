//! Manual check of the updater: `POLYREF_UPDATE_URL=… cargo run --example update_check [--download]`.
fn main() -> anyhow::Result<()> {
    let rel = polyref::update::check()?;
    println!("{rel:#?}");
    if let (Some(r), true) = (rel, std::env::args().any(|a| a == "--download")) {
        let p = polyref::update::download(&r, |_| {})?;
        println!("downloaded {}", p.display());
    }
    Ok(())
}
