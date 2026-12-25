//! `phane-format`: the phane character format.
//!
//! A character exists in three forms: the editing directory (JSON, `.bin`
//! arrays and PNG textures, loaded by [`dir::load`]), `.phanepack` (that
//! directory zipped), and the read-only runtime file `.phane`, written by
//! [`phane_file::write`] and read by [`phane_file::read`]. Both paths meet in a
//! validated [`Document`], the definition the runtime instantiates.

pub mod codec;
pub mod dir;
pub mod keys;
pub mod ktx2;
pub mod model;
pub mod phane_file;
pub mod project;
pub mod schema;
pub mod types;

pub use model::*;
pub use project::*;
pub use types::*;

/// Why a character could not be read or written.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum FormatError {
    #[error("the data ends early")]
    Truncated,
    #[error("malformed data: {0}")]
    Malformed(&'static str),
    #[error("unsupported .phane major version {major}")]
    UnsupportedVersion { major: u16 },
    #[error("object {object}: {reason}")]
    Invalid { object: usize, reason: String },
    #[error("texture: {0}")]
    Image(String),
    #[error("{0}")]
    Directory(String),
}
