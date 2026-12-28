//! Liest PDF-Dateien. Streng statt nachsichtig: Was nicht zum Format passt, ist ein
//! Fehler. Ein geratener Inhalt fiele sonst erst im gedruckten Ergebnis auf.

mod document;
mod filters;
mod object;
mod parser;

use std::fmt;

pub use document::{Body, Document, Page};
pub use filters::{Raster, decode, inflate, paeth, unfilter_png};
pub use object::{Dict, Object};
pub use parser::is_regular;

/// Größte Datei und größter entpackter Inhalt.
pub const MAX_BYTES: usize = 512 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Die Datei verletzt das Format.
    Broken(String),
    /// Gültig, lässt sich aber nicht ohne Verlust zusammenfügen.
    Unsupported(String),
}

pub type Result<T> = std::result::Result<T, Error>;

pub fn broken<T>(what: impl Into<String>) -> Result<T> {
    Err(Error::Broken(what.into()))
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Broken(what) => write!(f, "beschädigte Datei: {what}"),
            Error::Unsupported(what) => write!(f, "nicht unterstützt: {what}"),
        }
    }
}

impl std::error::Error for Error {}
