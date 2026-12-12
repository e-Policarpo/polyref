//! Polyref core: identifiers, metadata lookup, the library and BibTeX output.
//! Used by the `polyref` CLI and the `polyref-gui` desktop app.

pub mod entry;
pub mod fetch;
pub mod ident;
pub mod library;
pub mod metadata;
pub mod cite;
pub mod pages;
pub mod pdf;
pub mod published;
pub mod resolve;
pub mod update;
